use std::collections::HashMap;

use lexical::{FromLexical, FromLexicalWithOptions, ToLexical, ToLexicalWithOptions};
use ryml::{NodeId, NodeType, Tree};

use super::{
    borrow::{
        Buffer as BorrowedBuffer, BufferElem, Bytes as BorrowedBytes, Curves as BorrowedCurves,
        Parameter as BorrowedParameter, ParameterIO as BorrowedParameterIO,
        ParameterList as BorrowedParameterList, ParameterObject as BorrowedParameterObject,
    },
    owned::*,
    *,
};
use crate::{Error, Result, types::*, yaml::*};

impl ParameterIO {
    /// Parse ParameterIO from YAML text.
    pub fn from_text(text: impl AsRef<str>) -> Result<Self> {
        let tree = ryml::parse::parse_tree(text.as_ref().as_bytes())?;
        let root = tree.root();
        read_parameter_io(&tree, root)
    }

    /// Serialize the parameter IO to YAML, returning an error instead of
    /// panicking on failure.
    pub fn try_to_text(&self) -> Result<std::string::String> {
        let mut tree = new_tree()?;
        write_parameter_io(&mut tree, self)?;
        emit_tree(&tree)
    }

    /// Serialize the parameter IO to YAML.
    pub fn to_text(&self) -> std::string::String {
        self.try_to_text()
            .expect("ParameterIO should serialize to YAML without error")
    }
}

#[inline(always)]
fn recognize_tag(tag: &str) -> Option<TagBasedType> {
    match tag {
        "!str32" | "!str64" | "!str256" => Some(TagBasedType::Str),
        "!u" => Some(TagBasedType::Int),
        _ => None,
    }
}

fn scalar_to_value(tag: &str, scalar: Scalar) -> Result<Parameter> {
    Ok(match scalar {
        Scalar::String(s) => {
            match tag {
                "!str32" => Parameter::String32(s.into()),
                "!str64" => Parameter::String64(Box::new(s.into())),
                "!str256" => Parameter::String256(Box::new(s.into())),
                _ => Parameter::StringRef(s),
            }
        }
        Scalar::Int(i) => {
            if tag == "!u" {
                Parameter::U32(i as u32)
            } else {
                Parameter::I32(i as i32)
            }
        }
        Scalar::Float(f) => Parameter::F32(f as f32),
        Scalar::Bool(b) => Parameter::Bool(b),
        Scalar::Null => {
            match tag {
                "!str32" => Parameter::String32(Default::default()),
                "!str64" => Parameter::String64(Default::default()),
                "!str256" => Parameter::String256(Default::default()),
                _ => Parameter::StringRef(Default::default()),
            }
        }
    })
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

/// Get a node's value tag, or an empty string if the node has no tag.
#[inline]
fn node_tag(tree: &Tree, id: NodeId) -> &str {
    tree.val_tag(id)
        .and_then(|tag| core::str::from_utf8(tag).ok())
        .unwrap_or("")
}

#[inline(always)]
fn parse_num<T: FromLexicalWithOptions + FromLexical>(tree: &Tree, id: NodeId) -> Result<T> {
    let val = node_val(tree, id)?;
    match T::from_lexical(val.as_bytes()) {
        Ok(v) => Ok(v),
        Err(_) => {
            let opts = T::Options::default();
            Ok(T::from_lexical_with_options::<
                { lexical::NumberFormatBuilder::hexadecimal() },
            >(
                val.trim_start_matches("0x").as_bytes(), &opts
            )?)
        }
    }
}

macro_rules! read_struct_from_node {
    ($fn_name:ident, $type:tt, $($field:tt),+) => {
        fn $fn_name(tree: &Tree, id: NodeId) -> Result<$type> {
            let mut iter = tree.children(id);
            Ok($type {
                $(
                    $field: parse_num(
                        tree,
                        iter.next().ok_or(Error::InvalidData(concat!(
                            stringify!($type),
                            " missing field ",
                            stringify!($field)
                        )))?,
                    )?,
                )+
            })
        }
    };
}
read_struct_from_node!(read_vector2f, Vector2f, x, y);
read_struct_from_node!(read_vector3f, Vector3f, x, y, z);
read_struct_from_node!(read_vector4f, Vector4f, x, y, z, t);
read_struct_from_node!(read_quat, Quat, a, b, c, d);
read_struct_from_node!(read_color, Color, r, g, b, a);

fn read_curves<const N: usize>(tree: &Tree, id: NodeId) -> Result<[Curve; N]> {
    let mut iter = tree.children(id);
    let mut curves = [Curve::default(); N];
    for curve in &mut curves {
        curve.a = parse_num(
            tree,
            iter.next()
                .ok_or(Error::InvalidData("YAML curve missing a"))?,
        )?;
        curve.b = parse_num(
            tree,
            iter.next()
                .ok_or(Error::InvalidData("YAML curve missing a"))?,
        )?;
        for f in &mut curve.floats {
            *f = parse_num(
                tree,
                iter.next()
                    .ok_or(Error::InvalidData("YAML curve missing a float"))?,
            )?;
        }
    }
    Ok(curves)
}

#[inline(always)]
fn read_buf<T: FromLexical + FromLexicalWithOptions>(tree: &Tree, id: NodeId) -> Result<Vec<T>> {
    tree.children(id)
        .map(|child| parse_num(tree, child))
        .collect::<Result<_>>()
}

fn parse_parameter(tree: &Tree, id: NodeId) -> Result<Parameter> {
    let tag = node_tag(tree, id);
    let param = if tree.is_seq(id) {
        match tag {
            "!vec2" => read_vector2f(tree, id)?.into(),
            "!vec3" => read_vector3f(tree, id)?.into(),
            "!vec4" => read_vector4f(tree, id)?.into(),
            "!quat" => read_quat(tree, id)?.into(),
            "!color" => read_color(tree, id)?.into(),
            "!curve" => {
                match tree.num_children(id) {
                    32 => read_curves::<1>(tree, id)?.into(),
                    64 => read_curves::<2>(tree, id)?.into(),
                    96 => read_curves::<3>(tree, id)?.into(),
                    128 => read_curves::<4>(tree, id)?.into(),
                    _ => return Err(Error::InvalidData("Invalid curve: wrong number of values")),
                }
            }
            "!buffer_int" => read_buf::<i32>(tree, id)?.into(),
            "!buffer_f32" => read_buf::<f32>(tree, id)?.into(),
            "!buffer_u32" => read_buf::<u32>(tree, id)?.into(),
            "!buffer_binary" => read_buf::<u8>(tree, id)?.into(),
            _ => {
                return Err(Error::InvalidData(
                    "Invalid parameter: sequence without known tag",
                ));
            }
        }
    } else {
        let tag_type = recognize_tag(tag).or_else(|| get_tag_based_type(tag));
        let quoted = tree.node(id).ty().is_val_quoted();
        scalar_to_value(tag, parse_scalar(tag_type, node_val(tree, id)?, quoted)?)?
    };
    Ok(param)
}

#[rustfmt::skip]
macro_rules! read_map {
    ($tree:expr, $node:expr, $m:expr, $fn:expr) => {
        if !$tree.is_map($node) {
            return Err(Error::InvalidData("Expected map node"));
        }

        for child in $tree.children($node) {
            let value = $fn($tree, child)?;
            let quoted = $tree.node(child).ty().is_key_quoted();
            let key = node_key($tree, child)?;
            if let Some(hash) = (!quoted)
                .then(|| lexical::parse::<u32, &str>(key).ok())
                .flatten()
            {
                $m.insert(hash, value);
            } else {
                $m.insert(hash_name(key), value);
            }
        }
    };
}

fn read_parameter_object(tree: &Tree, id: NodeId) -> Result<ParameterObject> {
    let mut param_object = ParameterObject::with_capacity(tree.num_children(id) as usize);
    read_map!(tree, id, param_object, parse_parameter);
    Ok(param_object)
}

fn read_parameter_list(tree: &Tree, id: NodeId) -> Result<ParameterList> {
    let lists = tree
        .find_child(id, b"lists")
        .ok_or(Error::InvalidData("YAML parameter list has no lists"))?;
    let objects = tree
        .find_child(id, b"objects")
        .ok_or(Error::InvalidData("YAML parameter list has no objects"))?;
    let mut param_list = ParameterList::with_capacities(
        tree.num_children(objects) as usize,
        tree.num_children(lists) as usize,
    );
    read_map!(tree, objects, param_list.objects, read_parameter_object);
    read_map!(tree, lists, param_list.lists, read_parameter_list);
    Ok(param_list)
}

fn read_parameter_io(tree: &Tree, id: NodeId) -> Result<ParameterIO> {
    let version = tree
        .find_child(id, b"version")
        .ok_or(Error::InvalidData("YAML parameter IO has no version"))?;
    let data_type = tree
        .find_child(id, b"type")
        .ok_or(Error::InvalidData("YAML parameter IO has no type"))?;
    let param_root = tree
        .find_child(id, b"param_root")
        .ok_or(Error::InvalidData("YAML parameter IO has no param root"))?;
    let pio = ParameterIO {
        version: parse_num(tree, version)?,
        data_type: { node_val(tree, data_type)?.into() },
        param_root: read_parameter_list(tree, param_root)?,
    };
    Ok(pio)
}

macro_rules! fill_node_from_struct {
    ($tree:expr, $node:expr, $tag:literal, $struct:expr, $($field:tt),+) => {{
        $tree.change_type($node, NodeType::SEQ | NodeType::FLOW_SL);
        $(
            let _child = $tree.append_child($node)?;
            with_float_str($struct.$field as f64, |s| $tree.set_val(_child, s.as_bytes()))?;
        )+
        $tree.set_val_tag($node, $tag.as_bytes())?;
    }};
}

fn write_curves<const N: usize>(tree: &mut Tree, id: NodeId, curves: &[Curve; N]) -> Result<()> {
    tree.change_type(id, NodeType::SEQ | NodeType::FLOW_SL);
    for curve in curves {
        let a = tree.append_child(id)?;
        tree.set_val(a, lexical::to_string(curve.a).as_bytes())?;
        let b = tree.append_child(id)?;
        tree.set_val(b, lexical::to_string(curve.b).as_bytes())?;
        for float in curve.floats {
            let f = tree.append_child(id)?;
            with_float_str(float as f64, |s| tree.set_val(f, s.as_bytes()))?;
        }
    }
    tree.set_val_tag(id, b"!curve")?;
    Ok(())
}

#[inline]
fn write_buf<T: ToLexical + ToLexicalWithOptions>(
    tree: &mut Tree,
    id: NodeId,
    buf: &[T],
    use_hex: bool,
    tag: &str,
) -> Result<()> {
    tree.change_type(id, NodeType::SEQ | NodeType::FLOW_SL);
    for val in buf {
        let child = tree.append_child(id)?;
        let val = if use_hex {
            format_hex!(val)
        } else {
            lexical::to_string(*val)
        };
        tree.set_val(child, val.as_bytes())?;
    }
    tree.set_val_tag(id, tag.as_bytes())?;
    Ok(())
}

fn write_parameter(tree: &mut Tree, id: NodeId, param: &Parameter) -> Result<()> {
    match param {
        Parameter::Bool(b) => tree.set_val(id, if *b { b"true" } else { b"false" })?,
        Parameter::F32(f) => with_float_str(*f as f64, |s| tree.set_val(id, s.as_bytes()))?,
        Parameter::I32(i) => tree.set_val(id, lexical::to_string(*i).as_bytes())?,
        Parameter::Vec2(v) => fill_node_from_struct!(tree, id, "!vec2", v, x, y),
        Parameter::Vec3(v) => fill_node_from_struct!(tree, id, "!vec3", v, x, y, z),
        Parameter::Vec4(v) => fill_node_from_struct!(tree, id, "!vec4", v, x, y, z, t),
        Parameter::Color(c) => fill_node_from_struct!(tree, id, "!color", c, r, g, b, a),
        Parameter::String32(s) => {
            tree.set_val(id, s.as_bytes())?;
            tree.set_val_tag(id, b"!str32")?;
        }
        Parameter::String64(s) => {
            tree.set_val(id, s.as_bytes())?;
            tree.set_val_tag(id, b"!str64")?;
        }
        Parameter::Curve1(c) => write_curves(tree, id, c)?,
        Parameter::Curve2(c) => write_curves(tree, id, c)?,
        Parameter::Curve3(c) => write_curves(tree, id, c)?,
        Parameter::Curve4(c) => write_curves(tree, id, c)?,
        Parameter::BufferInt(buf) => {
            write_buf(tree, id, buf, false, "!buffer_int")?;
        }
        Parameter::BufferF32(buf) => {
            write_buf(tree, id, buf, false, "!buffer_f32")?;
        }
        Parameter::String256(s) => {
            tree.set_val(id, s.as_bytes())?;
            tree.set_val_tag(id, b"!str256")?;
        }
        Parameter::Quat(q) => fill_node_from_struct!(tree, id, "!quat", q, a, b, c, d),
        Parameter::U32(u) => {
            tree.set_val(id, format_hex!(u).as_bytes())?;
            tree.set_val_tag(id, b"!u")?;
        }
        Parameter::BufferU32(buf) => {
            write_buf(tree, id, buf, true, "!buffer_u32")?;
        }
        Parameter::BufferBinary(buf) => {
            write_buf(tree, id, buf, true, "!buffer_binary")?;
        }
        Parameter::StringRef(s) => {
            if string_needs_quotes(s) {
                let ty = tree.node(id).ty();
                tree.set_type_flags(id, ty | NodeType::VAL_DQUO);
            }
            tree.set_val(id, s.as_bytes())?
        }
    }
    Ok(())
}

/// Only a leading sign or digit can start a number that `lexical` accepts, so
/// this prunes the numeric-name checks for ordinary identifiers.
#[inline]
fn may_be_number(bytes: &[u8]) -> bool {
    matches!(
        bytes.first(),
        Some(b'+' | b'-' | b' ' | b'\t' | b'0'..=b'9')
    )
}

fn write_parameter_object(
    tree: &mut Tree,
    id: NodeId,
    pobj: &ParameterObject,
    parent_hash: u32,
) -> Result<()> {
    tree.change_type(id, NodeType::MAP);
    let names = get_default_name_table();
    for (i, (key, val)) in pobj.0.iter().enumerate() {
        let child = tree.append_child(id)?;
        let needs_dquo = if let Some(name) = names.get_name(key.0, i, parent_hash) {
            let needs =
                may_be_number(name.as_bytes()) && lexical::parse::<u64, _>(name.as_bytes()).is_ok();
            tree.set_key(child, name.as_bytes())?;
            needs
        } else {
            tree.set_key(child, lexical::to_string(key.0).as_bytes())?;
            false
        };
        // `change_type` inside the recursive call clears KEY_STYLE, so re-apply
        // quoting here (after the recursive write) for a numeric parameter key.
        write_parameter(tree, child, val)?;
        if needs_dquo {
            let ty = tree.node(child).ty();
            tree.set_type_flags(child, ty | NodeType::KEY_DQUO);
        }
    }
    tree.set_val_tag(id, b"!obj")?;
    Ok(())
}

fn write_parameter_list(
    tree: &mut Tree,
    id: NodeId,
    plist: &ParameterList,
    parent_hash: u32,
) -> Result<()> {
    tree.change_type(id, NodeType::MAP);
    let names = get_default_name_table();
    let objects = tree.append_child(id)?;
    tree.set_key(objects, b"objects")?;
    tree.change_type(objects, NodeType::MAP);
    for (i, (key, val)) in plist.objects.0.iter().enumerate() {
        let child = tree.append_child(objects)?;
        let needs_dquo = if let Some(name) = names.get_name(key.0, i, parent_hash) {
            let needs =
                may_be_number(name.as_bytes()) && lexical::parse::<u64, _>(name.as_bytes()).is_ok();
            tree.set_key(child, name.as_bytes())?;
            needs
        } else {
            tree.set_key(child, lexical::to_string(key.0).as_bytes())?;
            false
        };
        // `write_parameter_object` runs `change_type` on `child`, which clears
        // KEY_STYLE; re-apply quoting for a numeric object key afterwards.
        write_parameter_object(tree, child, val, key.0)?;
        if needs_dquo {
            let ty = tree.node(child).ty();
            tree.set_type_flags(child, ty | NodeType::KEY_DQUO);
        }
    }
    let lists = tree.append_child(id)?;
    tree.set_key(lists, b"lists")?;
    tree.change_type(lists, NodeType::MAP);
    for (i, (key, val)) in plist.lists.0.iter().enumerate() {
        let child = tree.append_child(lists)?;
        let needs_dquo = if let Some(name) = names.get_name(key.0, i, parent_hash) {
            let needs =
                may_be_number(name.as_bytes()) && lexical::parse::<u64, _>(name.as_bytes()).is_ok();
            tree.set_key(child, name.as_bytes())?;
            needs
        } else {
            tree.set_key(child, lexical::to_string(key.0).as_bytes())?;
            false
        };
        write_parameter_list(tree, child, val, key.0)?;
        if needs_dquo {
            let ty = tree.node(child).ty();
            tree.set_type_flags(child, ty | NodeType::KEY_DQUO);
        }
    }
    tree.set_val_tag(id, b"!list")?;
    Ok(())
}

fn write_parameter_io(tree: &mut Tree, pio: &ParameterIO) -> Result<()> {
    let root = tree.root();
    tree.change_type(root, NodeType::MAP);
    tree.set_val_tag(root, b"!io")?;
    let version = get_or_append_child(tree, root, "version")?;
    tree.set_val(version, lexical::to_string(pio.version).as_bytes())?;
    let data_type = get_or_append_child(tree, root, "type")?;
    tree.set_val(data_type, pio.data_type.as_bytes())?;
    let param_root = tree.append_child(root)?;
    tree.set_key(param_root, b"param_root")?;
    write_parameter_list(tree, param_root, &pio.param_root, ROOT_KEY.0)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Borrowed direct YAML emission.
//
// Walks borrowed `aamp::borrow` views straight into a `ryml::Tree`. It never
// calls `to_owned` or otherwise materializes an owned tree, reuses the scalar
// formatting, tag and quoting helpers from `crate::yaml`, and matches the
// owned emitter byte for byte.
// ---------------------------------------------------------------------------

fn write_parameter_borrowed(
    tree: &mut Tree,
    id: NodeId,
    param: &BorrowedParameter<'_>,
) -> Result<()> {
    match param {
        BorrowedParameter::Bool(b) => tree.set_val(id, if *b { b"true" } else { b"false" })?,
        BorrowedParameter::F32(f) => with_float_str(*f as f64, |s| tree.set_val(id, s.as_bytes()))?,
        BorrowedParameter::I32(i) => tree.set_val(id, lexical::to_string(*i).as_bytes())?,
        BorrowedParameter::U32(u) => {
            tree.set_val(id, format_hex!(u).as_bytes())?;
            tree.set_val_tag(id, b"!u")?;
        }
        BorrowedParameter::Vec2(v) => fill_node_from_struct!(tree, id, "!vec2", v, x, y),
        BorrowedParameter::Vec3(v) => fill_node_from_struct!(tree, id, "!vec3", v, x, y, z),
        BorrowedParameter::Vec4(v) => fill_node_from_struct!(tree, id, "!vec4", v, x, y, z, t),
        BorrowedParameter::Color(c) => fill_node_from_struct!(tree, id, "!color", c, r, g, b, a),
        BorrowedParameter::String32(s) => {
            tree.set_val(id, s.as_str()?.as_bytes())?;
            tree.set_val_tag(id, b"!str32")?;
        }
        BorrowedParameter::String64(s) => {
            tree.set_val(id, s.as_str()?.as_bytes())?;
            tree.set_val_tag(id, b"!str64")?;
        }
        BorrowedParameter::String256(s) => {
            tree.set_val(id, s.as_str()?.as_bytes())?;
            tree.set_val_tag(id, b"!str256")?;
        }
        BorrowedParameter::Quat(q) => fill_node_from_struct!(tree, id, "!quat", q, a, b, c, d),
        BorrowedParameter::Curve1(c) => write_curves_borrowed(tree, id, c)?,
        BorrowedParameter::Curve2(c) => write_curves_borrowed(tree, id, c)?,
        BorrowedParameter::Curve3(c) => write_curves_borrowed(tree, id, c)?,
        BorrowedParameter::Curve4(c) => write_curves_borrowed(tree, id, c)?,
        BorrowedParameter::BufferInt(buf) => {
            write_buf_numeric_borrowed(tree, id, buf, false, "!buffer_int")?;
        }
        BorrowedParameter::BufferF32(buf) => {
            write_buf_numeric_borrowed(tree, id, buf, false, "!buffer_f32")?;
        }
        BorrowedParameter::BufferU32(buf) => {
            write_buf_numeric_borrowed(tree, id, buf, true, "!buffer_u32")?;
        }
        BorrowedParameter::BufferBinary(buf) => {
            write_buf_binary_borrowed(tree, id, buf, "!buffer_binary")?;
        }
        BorrowedParameter::StringRef(s) => {
            let s = s.as_str()?;
            if string_needs_quotes(s) {
                let ty = tree.node(id).ty();
                tree.set_type_flags(id, ty | NodeType::VAL_DQUO);
            }
            tree.set_val(id, s.as_bytes())?;
        }
    }
    Ok(())
}

fn write_curves_borrowed<const N: usize>(
    tree: &mut Tree,
    id: NodeId,
    curves: &BorrowedCurves<'_, N>,
) -> Result<()> {
    tree.change_type(id, NodeType::SEQ | NodeType::FLOW_SL);
    for curve in curves.iter() {
        let a = tree.append_child(id)?;
        tree.set_val(a, lexical::to_string(curve.a).as_bytes())?;
        let b = tree.append_child(id)?;
        tree.set_val(b, lexical::to_string(curve.b).as_bytes())?;
        for float in curve.floats {
            let f = tree.append_child(id)?;
            with_float_str(float as f64, |s| tree.set_val(f, s.as_bytes()))?;
        }
    }
    tree.set_val_tag(id, b"!curve")?;
    Ok(())
}

fn write_buf_numeric_borrowed<T>(
    tree: &mut Tree,
    id: NodeId,
    buf: &BorrowedBuffer<'_, T>,
    use_hex: bool,
    tag: &str,
) -> Result<()>
where
    T: BufferElem + ToLexical + ToLexicalWithOptions,
{
    tree.change_type(id, NodeType::SEQ | NodeType::FLOW_SL);
    for val in buf.iter() {
        let child = tree.append_child(id)?;
        let val = if use_hex {
            format_hex!(&val)
        } else {
            lexical::to_string(val)
        };
        tree.set_val(child, val.as_bytes())?;
    }
    tree.set_val_tag(id, tag.as_bytes())?;
    Ok(())
}

fn write_buf_binary_borrowed(
    tree: &mut Tree,
    id: NodeId,
    buf: &BorrowedBytes<'_>,
    tag: &str,
) -> Result<()> {
    tree.change_type(id, NodeType::SEQ | NodeType::FLOW_SL);
    for byte in buf.as_bytes()? {
        let child = tree.append_child(id)?;
        tree.set_val(child, format_hex!(byte).as_bytes())?;
    }
    tree.set_val_tag(id, tag.as_bytes())?;
    Ok(())
}

/// Deduplicate binary-order `(hash, value)` pairs into owned IndexMap-like
/// order: each hash appears once at its FIRST occurrence position, with the
/// value from its LAST occurrence. Return pairs in deduped sequence order with
/// zero-based dedup indices for name recovery.
fn dedup_entries<T>(iter: impl Iterator<Item = (Name, T)>) -> Vec<(usize, Name, T)> {
    let mut pos: HashMap<u32, usize> = HashMap::new();
    let mut entries: Vec<(Name, T)> = Vec::new();
    for (hash, val) in iter {
        let h = hash.0;
        if let Some(&i) = pos.get(&h) {
            entries[i].1 = val; // last value wins at the first position
        } else {
            pos.insert(h, entries.len());
            entries.push((hash, val));
        }
    }
    entries
        .into_iter()
        .enumerate()
        .map(|(i, (key, val))| (i, key, val))
        .collect()
}

fn write_parameter_object_borrowed(
    tree: &mut Tree,
    id: NodeId,
    pobj: &BorrowedParameterObject<'_>,
    parent_hash: u32,
) -> Result<()> {
    tree.change_type(id, NodeType::MAP);
    let names = get_default_name_table();
    for (i, key, val) in dedup_entries(pobj.iter()) {
        let child = tree.append_child(id)?;
        let needs_dquo = if let Some(name) = names.get_name(key.0, i, parent_hash) {
            let needs =
                may_be_number(name.as_bytes()) && lexical::parse::<u64, _>(name.as_bytes()).is_ok();
            tree.set_key(child, name.as_bytes())?;
            needs
        } else {
            tree.set_key(child, lexical::to_string(key.0).as_bytes())?;
            false
        };
        // `write_parameter_borrowed` may run `change_type` on `child` (e.g.
        // curves), which clears KEY_STYLE; re-apply quoting afterwards.
        write_parameter_borrowed(tree, child, &val)?;
        if needs_dquo {
            let ty = tree.node(child).ty();
            tree.set_type_flags(child, ty | NodeType::KEY_DQUO);
        }
    }
    tree.set_val_tag(id, b"!obj")?;
    Ok(())
}

fn write_parameter_list_borrowed(
    tree: &mut Tree,
    id: NodeId,
    plist: &BorrowedParameterList<'_>,
    parent_hash: u32,
) -> Result<()> {
    tree.change_type(id, NodeType::MAP);
    let names = get_default_name_table();
    let objects = tree.append_child(id)?;
    tree.set_key(objects, b"objects")?;
    tree.change_type(objects, NodeType::MAP);
    for (i, key, val) in dedup_entries(plist.objects().iter()) {
        let child = tree.append_child(objects)?;
        let needs_dquo = if let Some(name) = names.get_name(key.0, i, parent_hash) {
            let needs =
                may_be_number(name.as_bytes()) && lexical::parse::<u64, _>(name.as_bytes()).is_ok();
            tree.set_key(child, name.as_bytes())?;
            needs
        } else {
            tree.set_key(child, lexical::to_string(key.0).as_bytes())?;
            false
        };
        write_parameter_object_borrowed(tree, child, &val, key.0)?;
        if needs_dquo {
            let ty = tree.node(child).ty();
            tree.set_type_flags(child, ty | NodeType::KEY_DQUO);
        }
    }
    let lists = tree.append_child(id)?;
    tree.set_key(lists, b"lists")?;
    tree.change_type(lists, NodeType::MAP);
    for (i, key, val) in dedup_entries(plist.lists().iter()) {
        let child = tree.append_child(lists)?;
        let needs_dquo = if let Some(name) = names.get_name(key.0, i, parent_hash) {
            let needs =
                may_be_number(name.as_bytes()) && lexical::parse::<u64, _>(name.as_bytes()).is_ok();
            tree.set_key(child, name.as_bytes())?;
            needs
        } else {
            tree.set_key(child, lexical::to_string(key.0).as_bytes())?;
            false
        };
        write_parameter_list_borrowed(tree, child, &val, key.0)?;
        if needs_dquo {
            let ty = tree.node(child).ty();
            tree.set_type_flags(child, ty | NodeType::KEY_DQUO);
        }
    }
    tree.set_val_tag(id, b"!list")?;
    Ok(())
}

fn write_parameter_io_borrowed(tree: &mut Tree, pio: &BorrowedParameterIO<'_>) -> Result<()> {
    let root = tree.root();
    tree.change_type(root, NodeType::MAP);
    tree.set_val_tag(root, b"!io")?;
    let version = get_or_append_child(tree, root, "version")?;
    tree.set_val(version, lexical::to_string(pio.version).as_bytes())?;
    let data_type = get_or_append_child(tree, root, "type")?;
    tree.set_val(data_type, pio.data_type.as_str()?.as_bytes())?;
    let param_root = tree.append_child(root)?;
    tree.set_key(param_root, b"param_root")?;
    write_parameter_list_borrowed(tree, param_root, &pio.param_root, ROOT_KEY.0)?;
    Ok(())
}

struct BorrowedEmitter<'a> {
    pio:  &'a BorrowedParameterIO<'a>,
    tree: Tree,
}

impl<'a> BorrowedParameterIO<'a> {
    /// Serialize the borrowed parameter IO to YAML by walking the borrowed
    /// views directly into ryml, without building an owned tree.
    ///
    /// Panics on a serialization error, matching the owned
    /// [`ParameterIO::to_text`] panic behavior.
    pub fn to_text(&self) -> std::string::String {
        Self::try_to_text(self).expect("ParameterIO should serialize to YAML without error")
    }

    /// Serialize the borrowed parameter IO to YAML, returning an error instead
    /// of panicking on failure.
    pub fn try_to_text(&self) -> Result<std::string::String> {
        BorrowedEmitter::new(self)?.emit()
    }
}

impl<'a> BorrowedEmitter<'a> {
    fn new(pio: &'a BorrowedParameterIO<'a>) -> Result<Self> {
        Ok(Self {
            pio,
            tree: new_tree()?,
        })
    }

    fn emit(self) -> Result<std::string::String> {
        let Self { pio, mut tree } = self;
        write_parameter_io_borrowed(&mut tree, pio)?;
        emit_tree(&tree)
    }
}

#[cfg(test)]
mod tests {
    use rayon::prelude::*;

    use super::*;

    #[test]
    fn test_names() {
        let table = get_default_name_table();
        let parent_hash: u32 = 2814088591;
        assert_eq!(table.get_name(parent_hash, 0, 0).unwrap(), "AI");
        let hash: u32 = 2157271501;
        let index: usize = 35;
        assert_eq!(table.get_name(hash, index, parent_hash).unwrap(), "AI_35");
    }

    #[test]
    fn parse() {
        let text = std::fs::read_to_string("test/aamp/test.yml").unwrap();
        let pio = ParameterIO::from_text(text).unwrap();
        assert_eq!(
            pio.param_root
                .objects
                .0
                .get(&Name::from_str("TestContent"))
                .unwrap()
                .0
                .get(&Name::from_str("Bool_0")),
            Some(&Parameter::Bool(true))
        );
    }

    static TEST_NAMES: &[&str] = &[
        "TestContent",
        "Bool_0",
        "Bool_1",
        "F32_0",
        "F32_1",
        "F32_2",
        "Vec2",
        "Vec3",
        "Vec4",
        "Color",
        "Str32_0",
        "Str32_1",
        "Str32_2",
        "Str64",
        "Curve1",
        "BufferInt",
        "BufferF32",
        "Str256",
        "Str256_2",
        "Quat",
        "U32",
        "U32_1",
        "BufferU32",
        "BufferBinary",
        "StringRef_0",
        "StringRef_1",
        "StringRef_2",
        "StringRef_3",
        "0",
        "1",
        "56",
    ];

    #[test]
    fn text_roundtrip() {
        {
            let table = get_default_name_table();
            for name in TEST_NAMES {
                table.add_name(*name);
            }
        }
        let text = std::fs::read_to_string("test/aamp/test.yml").unwrap();
        let pio = ParameterIO::from_text(text).unwrap();
        let text2 = pio.to_text();
        let pio2 = ParameterIO::from_text(&text2).unwrap();
        assert_eq!(pio, pio2);
    }

    #[test]
    fn bin_to_text() {
        let files: Vec<_> = jwalk::WalkDir::new("test/aamp")
            .into_iter()
            .filter_map(|f| {
                f.ok().and_then(|f| {
                    (f.file_type().is_file() && !f.file_name().to_str().unwrap().ends_with("yml"))
                        .then(|| f.path())
                })
            })
            .collect();
        #[cfg(miri)]
        let files = &files[..files.len().min(2)];
        files.into_par_iter().for_each(|file| {
            let data = std::fs::read(file).unwrap();
            let pio = ParameterIO::from_binary(data).unwrap();
            pio.to_text();
        });
    }

    #[test]
    fn bin_text_roundtrip() {
        let files: Vec<_> = jwalk::WalkDir::new("test/aamp")
            .into_iter()
            .filter_map(|f| {
                f.ok().and_then(|f| {
                    (f.file_type().is_file() && !f.file_name().to_str().unwrap().ends_with("yml"))
                        .then(|| f.path())
                })
            })
            .collect();
        #[cfg(miri)]
        let files = &files[..files.len().min(2)];
        files.into_par_iter().for_each(|file| {
            println!("{}", file.file_name().unwrap().to_str().unwrap());
            let data = std::fs::read(file).unwrap();
            let pio = ParameterIO::from_binary(data).unwrap();
            let text = pio.to_text();
            let pio2 = ParameterIO::from_text(text).unwrap();
            assert_eq!(pio, pio2);
        });
    }
}
