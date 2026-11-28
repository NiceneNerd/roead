use base64::Engine;
use ryml::{NodeId, NodeType, Tree};

use super::*;
use crate::{Error, Result, yaml::*};

impl Byml {
    /// Parse BYML document from YAML text.
    pub fn from_text(text: impl AsRef<str>) -> Result<Byml> {
        Parser::new(text.as_ref())?.parse()
    }

    /// Serialize the document to YAML. This can only be done for Null, Array,
    /// or Hash nodes.
    pub fn to_text(&self) -> std::string::String {
        Self::try_to_text(self).expect("BYML must be container or null to serialize")
    }

    /// Serialize the document to YAML, returning an error for an unsupported
    /// scalar root instead of panicking.
    pub fn try_to_text(&self) -> Result<std::string::String> {
        Emitter::new(self)?.emit()
    }
}

#[inline]
fn is_binary_tag(tag: &str) -> bool {
    tag == "tag:yaml.org,2002:binary" || tag == "!!binary"
}

#[inline]
fn recognize_tag(tag: &str) -> Option<TagBasedType> {
    match tag {
        "!f64" => Some(TagBasedType::Float),
        "!u" | "!l" | "!ul" => Some(TagBasedType::Int),
        "tag:yaml.org,2002:binary" | "!!binary" | "!!file" => Some(TagBasedType::Str),
        _ => None,
    }
}

/// Get a node's value tag, or an empty string if the node has no tag.
#[inline]
fn node_tag(tree: &Tree, id: NodeId) -> &str {
    tree.val_tag(id)
        .and_then(|tag| core::str::from_utf8(tag).ok())
        .unwrap_or("")
}

/// Get the text of a node's value, or an error if the node has no value.
#[inline]
fn node_val(tree: &Tree, id: NodeId) -> Result<&str> {
    let val = tree
        .val(id)
        .ok_or(Error::InvalidData("YAML node has no value"))?;
    Ok(core::str::from_utf8(val)?)
}

/// Get the text of a node's key, or an error if the node has no key.
#[inline]
fn node_key(tree: &Tree, id: NodeId) -> Result<&str> {
    let key = tree
        .key(id)
        .ok_or(Error::InvalidData("YAML node has no key"))?;
    Ok(core::str::from_utf8(key)?)
}

struct Parser(Tree);

impl Parser {
    fn new(text: &str) -> Result<Self> {
        Ok(Self(ryml::parse::parse_tree(text.as_bytes())?))
    }

    fn parse_node(tree: &Tree, id: NodeId) -> Result<Byml> {
        if tree.is_map(id) {
            match node_tag(tree, id) {
                "!h" => {
                    Ok(Byml::HashMap(
                        tree.children(id)
                            .map(|child| {
                                let key = node_key(tree, child)?.parse().map_err(|_| {
                                    Error::Any("Expected integer hash key".to_owned())
                                })?;
                                let value = Self::parse_node(tree, child)?;
                                Ok((key, value))
                            })
                            .collect::<Result<_>>()?,
                    ))
                }
                "!vh" => {
                    Ok(Byml::ValueHashMap(
                        tree.children(id)
                            .map(|child| {
                                let key = node_key(tree, child)?.parse().map_err(|_| {
                                    Error::Any("Expected integer hash key".to_owned())
                                })?;
                                let value = Self::parse_node(tree, child)?;
                                Ok((key, (value, 0)))
                            })
                            .collect::<Result<_>>()?,
                    ))
                }
                _ => {
                    Ok(Byml::Map(
                        tree.children(id)
                            .map(|child| {
                                let key = node_key(tree, child)?;
                                let value = Self::parse_node(tree, child)?;
                                Ok((key.into(), value))
                            })
                            .collect::<Result<_>>()?,
                    ))
                }
            }
        } else if tree.is_seq(id) {
            Ok(Byml::Array(
                tree.children(id)
                    .map(|child| Self::parse_node(tree, child))
                    .collect::<Result<_>>()?,
            ))
        } else {
            let tag = node_tag(tree, id);
            let tag_type = get_tag_based_type(tag).or_else(|| recognize_tag(tag));
            let quoted = tree.node(id).ty().is_val_quoted();
            let scalar = parse_scalar(tag_type, node_val(tree, id)?, quoted)?;
            match scalar {
                Scalar::Bool(b) => Ok(Byml::Bool(b)),
                Scalar::Float(f) => {
                    match tag {
                        "!f64" => Ok(Byml::Double(f)),
                        _ => Ok(Byml::Float(f as f32)),
                    }
                }
                Scalar::Int(i) => {
                    match tag {
                        "!u" => Ok(Byml::U32(i as u32)),
                        "!ul" => Ok(Byml::U64(i as u64)),
                        "!l" => Ok(Byml::I64(i as i64)),
                        _ => Ok(Byml::I32(i as i32)),
                    }
                }
                Scalar::Null => Ok(Byml::Null),
                Scalar::String(s) => {
                    if is_binary_tag(tag) {
                        Ok(Byml::BinaryData(
                            base64::engine::general_purpose::STANDARD.decode(s)?,
                        ))
                    } else if tag == "!!file" {
                        Ok(Byml::FileData(
                            base64::engine::general_purpose::STANDARD.decode(s)?,
                        ))
                    } else {
                        Ok(Byml::String(s))
                    }
                }
            }
        }
    }

    fn parse(self) -> Result<Byml> {
        let root = self.0.root();
        Self::parse_node(&self.0, root)
    }
}

#[inline(always)]
fn should_use_inline(byml: &Byml) -> bool {
    let is_simple = |by: &Byml| !matches!(by, Byml::Array(_) | Byml::Map(_));
    match byml {
        Byml::Array(arr) => arr.len() < 10 && arr.iter().all(is_simple),
        Byml::Map(hash) => hash.len() < 10 && hash.iter().all(|(_, v)| is_simple(v)),
        _ => false,
    }
}

struct Emitter<'a>(&'a Byml, Tree);

impl<'a> Emitter<'a> {
    fn new(byml: &'a Byml) -> Result<Self> {
        Ok(Self(byml, new_tree()?))
    }

    fn build_node(tree: &mut Tree, dest: NodeId, byml: &Byml) -> Result<()> {
        match byml {
            Byml::Array(array) => {
                if should_use_inline(byml) {
                    tree.change_type(dest, NodeType::SEQ | NodeType::FLOW_SL);
                } else {
                    tree.change_type(dest, NodeType::SEQ);
                }
                for item in array {
                    let node = tree.append_child(dest)?;
                    Self::build_node(tree, node, item)?;
                }
            }
            Byml::Map(hash) => {
                if should_use_inline(byml) {
                    tree.change_type(dest, NodeType::MAP | NodeType::FLOW_SL);
                } else {
                    tree.change_type(dest, NodeType::MAP);
                }
                let mut map_items = hash.iter().collect::<Vec<_>>();
                map_items.sort_by(|a, b| a.0.cmp(b.0));
                for (key, value) in map_items {
                    let node = tree.append_child(dest)?;
                    tree.set_key(node, key.as_bytes())?;
                    if string_needs_quotes(key) {
                        let flags = tree.node(node).ty();
                        tree.set_type_flags(node, flags | NodeType::KEY_SQUO);
                    }
                    Self::build_node(tree, node, value)?;
                }
            }
            Byml::HashMap(hash) => {
                if should_use_inline(byml) {
                    tree.change_type(dest, NodeType::MAP | NodeType::FLOW_SL);
                } else {
                    tree.change_type(dest, NodeType::MAP);
                }
                let mut map_items = hash.iter().collect::<Vec<_>>();
                map_items.sort_by(|a, b| a.0.cmp(b.0));
                for (key, value) in map_items {
                    let node = tree.append_child(dest)?;
                    tree.set_key(node, key.to_string().as_bytes())?;
                    Self::build_node(tree, node, value)?;
                }
                tree.set_val_tag(dest, b"!h")?;
            }
            Byml::ValueHashMap(hash) => {
                if should_use_inline(byml) {
                    tree.change_type(dest, NodeType::MAP | NodeType::FLOW_SL);
                } else {
                    tree.change_type(dest, NodeType::MAP);
                }
                let mut map_items = hash.iter().collect::<Vec<_>>();
                map_items.sort_by(|a, b| a.0.cmp(b.0));
                for (key, (value, _)) in map_items {
                    let node = tree.append_child(dest)?;
                    tree.set_key(node, key.to_string().as_bytes())?;
                    Self::build_node(tree, node, value)?;
                }
                tree.set_val_tag(dest, b"!vh")?;
            }
            scalar => {
                match scalar {
                    Byml::String(s) => {
                        tree.set_val(dest, s.as_bytes())?;
                        if string_needs_quotes(s) {
                            let flags = tree.node(dest).ty();
                            tree.set_type_flags(dest, flags | NodeType::VAL_DQUO);
                        }
                    }
                    Byml::Bool(b) => tree.set_val(dest, if *b { b"true" } else { b"false" })?,
                    Byml::Float(f) => {
                        with_float_str(*f as f64, |s| tree.set_val(dest, s.as_bytes()))?
                    }
                    Byml::Double(d) => {
                        with_float_str(*d, |s| tree.set_val(dest, s.as_bytes()))?;
                        tree.set_val_tag(dest, b"!f64")?;
                    }
                    Byml::I32(i) => tree.set_val(dest, lexical::to_string(*i).as_bytes())?,
                    Byml::I64(i) => {
                        tree.set_val(dest, lexical::to_string(*i).as_bytes())?;
                        tree.set_val_tag(dest, b"!l")?;
                    }
                    Byml::U32(u) => {
                        tree.set_val(dest, format_hex!(u).as_bytes())?;
                        tree.set_val_tag(dest, b"!u")?;
                    }
                    Byml::U64(u) => {
                        tree.set_val(dest, format_hex!(u).as_bytes())?;
                        tree.set_val_tag(dest, b"!ul")?;
                    }
                    Byml::Null => tree.set_val(dest, b"null")?,
                    Byml::BinaryData(data) => {
                        tree.set_val(
                            dest,
                            base64::engine::general_purpose::STANDARD
                                .encode(data)
                                .as_bytes(),
                        )?;
                        tree.set_val_tag(dest, b"!!binary")?;
                    }
                    Byml::FileData(data) => {
                        tree.set_val(
                            dest,
                            base64::engine::general_purpose::STANDARD
                                .encode(data)
                                .as_bytes(),
                        )?;
                        tree.set_val_tag(dest, b"!!file")?;
                    }
                    _ => unreachable!("container variants are handled above"),
                }
            }
        }
        Ok(())
    }

    fn emit(self) -> Result<std::string::String> {
        let Self(byml, mut tree) = self;
        let root = tree.root();
        match byml {
            Byml::Map(_) | Byml::HashMap(_) | Byml::ValueHashMap(_) => tree.to_map(root),
            Byml::Array(_) => tree.to_seq(root),
            Byml::Null => return Ok("null".to_string()),
            _ => {
                return Err(Error::Any(
                    "Can only serialize Hash, Array, or Null nodes to YAML".into(),
                ));
            }
        };
        Self::build_node(&mut tree, root, byml)?;
        emit_tree(&tree)
    }
}

// ---------------------------------------------------------------------------
// Borrowed direct YAML emission.
//
// Walks `byml::borrow::Byml` views straight into a `ryml::Tree`. It never
// calls `to_owned` or otherwise materializes an owned tree, and reuses the
// scalar formatting, tag, quoting, Base64, and float helpers from
// `crate::yaml` so the output matches the owned emitter byte for byte.
// ---------------------------------------------------------------------------
#[cfg(feature = "byml")]
mod borrow_emit {
    use base64::Engine;
    use ryml::{NodeId, NodeType, Tree};

    use crate::{Error, Result, byml::borrow::Byml as BorrowedByml, yaml::*};

    impl<'a> BorrowedByml<'a> {
        /// Serialize the borrowed document to YAML by walking the borrowed
        /// views directly into ryml, without building an owned tree.
        ///
        /// Panics on an unsupported scalar root, matching
        /// [`crate::byml::Byml::to_text`] on the owned model.
        pub fn to_text(&self) -> std::string::String {
            Self::try_to_text(self).expect("BYML must be container or null to serialize")
        }

        /// Serialize the borrowed document to YAML, returning an error for an
        /// unsupported scalar root instead of panicking.
        pub fn try_to_text(&self) -> Result<std::string::String> {
            BorrowedEmitter::new(self)?.emit()
        }
    }

    struct BorrowedEmitter<'a>(&'a BorrowedByml<'a>, Tree);

    impl<'a> BorrowedEmitter<'a> {
        fn new(byml: &'a BorrowedByml<'a>) -> Result<Self> {
            Ok(Self(byml, new_tree()?))
        }

        fn build_node(tree: &mut Tree, dest: NodeId, byml: &BorrowedByml<'a>) -> Result<()> {
            match byml {
                BorrowedByml::Array(array) => {
                    if borrow_should_use_inline(byml) {
                        tree.change_type(dest, NodeType::SEQ | NodeType::FLOW_SL);
                    } else {
                        tree.change_type(dest, NodeType::SEQ);
                    }
                    for item in array.iter() {
                        let node = tree.append_child(dest)?;
                        Self::build_node(tree, node, &item)?;
                    }
                }
                BorrowedByml::Map(hash) => {
                    if borrow_should_use_inline(byml) {
                        tree.change_type(dest, NodeType::MAP | NodeType::FLOW_SL);
                    } else {
                        tree.change_type(dest, NodeType::MAP);
                    }
                    let mut map_items: Vec<_> = hash.iter().collect();
                    map_items.sort_by(|a, b| {
                        a.0.as_str()
                            .expect("eager validation guarantees valid UTF-8")
                            .cmp(
                                b.0.as_str()
                                    .expect("eager validation guarantees valid UTF-8"),
                            )
                    });
                    for (key, value) in map_items {
                        let node = tree.append_child(dest)?;
                        let key_str = key
                            .as_str()
                            .expect("eager validation guarantees valid UTF-8");
                        tree.set_key(node, key_str.as_bytes())?;
                        if string_needs_quotes(key_str) {
                            let flags = tree.node(node).ty();
                            tree.set_type_flags(node, flags | NodeType::KEY_SQUO);
                        }
                        Self::build_node(tree, node, &value)?;
                    }
                }
                BorrowedByml::HashMap(hash) => {
                    if borrow_should_use_inline(byml) {
                        tree.change_type(dest, NodeType::MAP | NodeType::FLOW_SL);
                    } else {
                        tree.change_type(dest, NodeType::MAP);
                    }
                    let mut map_items: Vec<_> = hash.iter().collect();
                    map_items.sort_by(|a, b| a.0.cmp(&b.0));
                    for (key, value) in map_items {
                        let node = tree.append_child(dest)?;
                        tree.set_key(node, key.to_string().as_bytes())?;
                        Self::build_node(tree, node, &value)?;
                    }
                    tree.set_val_tag(dest, b"!h")?;
                }
                BorrowedByml::ValueHashMap(hash) => {
                    if borrow_should_use_inline(byml) {
                        tree.change_type(dest, NodeType::MAP | NodeType::FLOW_SL);
                    } else {
                        tree.change_type(dest, NodeType::MAP);
                    }
                    let mut map_items: Vec<_> = hash.iter().collect();
                    map_items.sort_by(|a, b| a.0.cmp(&b.0));
                    for (key, (value, _)) in map_items {
                        let node = tree.append_child(dest)?;
                        tree.set_key(node, key.to_string().as_bytes())?;
                        Self::build_node(tree, node, &value)?;
                    }
                    tree.set_val_tag(dest, b"!vh")?;
                }
                BorrowedByml::String(s) => {
                    let s = s.as_str().expect("eager validation guarantees valid UTF-8");
                    tree.set_val(dest, s.as_bytes())?;
                    if string_needs_quotes(s) {
                        let flags = tree.node(dest).ty();
                        tree.set_type_flags(dest, flags | NodeType::VAL_DQUO);
                    }
                }
                BorrowedByml::Bool(b) => tree.set_val(dest, if *b { b"true" } else { b"false" })?,
                BorrowedByml::Float(f) => {
                    with_float_str(*f as f64, |s| tree.set_val(dest, s.as_bytes()))?
                }
                BorrowedByml::Double(d) => {
                    with_float_str(*d, |s| tree.set_val(dest, s.as_bytes()))?;
                    tree.set_val_tag(dest, b"!f64")?;
                }
                BorrowedByml::I32(i) => tree.set_val(dest, lexical::to_string(*i).as_bytes())?,
                BorrowedByml::I64(i) => {
                    tree.set_val(dest, lexical::to_string(*i).as_bytes())?;
                    tree.set_val_tag(dest, b"!l")?;
                }
                BorrowedByml::U32(u) => {
                    tree.set_val(dest, format_hex!(u).as_bytes())?;
                    tree.set_val_tag(dest, b"!u")?;
                }
                BorrowedByml::U64(u) => {
                    tree.set_val(dest, format_hex!(u).as_bytes())?;
                    tree.set_val_tag(dest, b"!ul")?;
                }
                BorrowedByml::Null => tree.set_val(dest, b"null")?,
                BorrowedByml::BinaryData(data) => {
                    let bytes = data
                        .as_bytes()
                        .expect("eager validation guarantees readable bytes");
                    tree.set_val(
                        dest,
                        base64::engine::general_purpose::STANDARD
                            .encode(bytes)
                            .as_bytes(),
                    )?;
                    tree.set_val_tag(dest, b"!!binary")?;
                }
                BorrowedByml::FileData(data) => {
                    let bytes = data
                        .as_bytes()
                        .expect("eager validation guarantees readable bytes");
                    tree.set_val(
                        dest,
                        base64::engine::general_purpose::STANDARD
                            .encode(bytes)
                            .as_bytes(),
                    )?;
                    tree.set_val_tag(dest, b"!!file")?;
                }
            }
            Ok(())
        }

        fn emit(self) -> Result<std::string::String> {
            let Self(byml, mut tree) = self;
            let root = tree.root();
            match byml {
                BorrowedByml::Map(_) | BorrowedByml::HashMap(_) | BorrowedByml::ValueHashMap(_) => {
                    tree.to_map(root)
                }
                BorrowedByml::Array(_) => tree.to_seq(root),
                BorrowedByml::Null => return Ok("null".to_string()),
                _ => {
                    return Err(Error::Any(
                        "Can only serialize Hash, Array, or Null nodes to YAML".into(),
                    ));
                }
            };
            Self::build_node(&mut tree, root, byml)?;
            emit_tree(&tree)
        }
    }

    #[inline(always)]
    fn borrow_should_use_inline(byml: &BorrowedByml) -> bool {
        let is_simple =
            |by: &BorrowedByml| !matches!(by, BorrowedByml::Array(_) | BorrowedByml::Map(_));
        match byml {
            BorrowedByml::Array(arr) => arr.len() < 10 && arr.iter().all(|b| is_simple(&b)),
            BorrowedByml::Map(hash) => hash.len() < 10 && hash.iter().all(|(_, v)| is_simple(&v)),
            _ => false,
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::Endian;

    #[test]
    fn from_text() {
        for file in crate::byml::FILES {
            println!("{file}");
            let text = std::fs::read_to_string(
                std::path::Path::new("test/byml").join([file, ".yml"].join("")),
            )
            .unwrap();
            let byml = Byml::from_text(text).unwrap();
            let bytes =
                std::fs::read(std::path::Path::new("test/byml").join([file, ".byml"].join("")))
                    .unwrap();
            let binary_byml = Byml::from_binary(bytes).unwrap();
            assert_eq!(byml, binary_byml);
        }
    }

    #[test]
    fn text_roundtrip() {
        for file in crate::byml::FILES {
            println!("{file}");
            let text = std::fs::read_to_string(
                std::path::Path::new("test/byml").join([file, ".yml"].join("")),
            )
            .unwrap();
            let byml = Byml::from_text(text).unwrap();
            let text = byml.to_text();
            println!("{}", &text);
            let byml = Byml::from_text(text).unwrap();
            assert_eq!(byml, byml);
        }
    }

    #[test]
    fn quoted_keys_do_not_quote_unquoted_values() {
        let byml = Byml::from_text("'001': 029\n'002': '018'\n").unwrap();
        assert_eq!(byml["001"].as_i32().unwrap(), 29);
        assert_eq!(byml["002"].as_string().unwrap(), "018");
    }

    #[test]
    fn negative_zero() {
        let text = "Test: [0.0, -0.0, 1.2]";
        let byml = Byml::from_text(text).unwrap();
        let text2 = byml.to_text();
        assert!(text2.contains("0.0") && text2.contains("-0.0"));
    }

    #[test]
    fn deep_document_grows_tree_and_output_buffer() {
        let mut byml = Byml::String("leaf".into());
        for _ in 0..32 {
            byml = Byml::Array(vec![byml]);
        }

        let text = byml.to_text();
        assert_eq!(Byml::from_text(&text).unwrap(), byml);

        let binary = byml.to_binary(Endian::Big);
        let borrowed = crate::byml::borrow::Byml::from_binary(&binary).unwrap();
        assert_eq!(borrowed.to_text(), text);
    }
}
