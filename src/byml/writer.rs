//! Owned BYML binary writer.
//!
//! The in-memory `to_binary`/`to_binary_with_version` APIs work under
//! `alloc` without `std`. The `write` convenience that streams to an arbitrary
//! `std::io::Write + Seek` remains `std`-only. Both produce identical bytes.

use alloc::{collections::BTreeMap, rc::Rc, vec::Vec};

use hashbrown::HashMap;
use rustc_hash::FxBuildHasher;

use super::*;
use crate::{Endian, Error, Result, util::align};

impl Byml {
    /// Serialize the document to binary into the given writer. This can only
    /// be done for Null, Array, or Hash nodes.
    #[cfg(feature = "std")]
    pub fn write<W: std::io::Write + std::io::Seek>(
        &self,
        writer: &mut W,
        endian: Endian,
        version: u16,
    ) -> Result<()> {
        let buf = self.to_binary_vec(endian, version)?;
        writer.write_all(&buf)?;
        Ok(())
    }

    /// Serialize the document to bytes with the specified endianness and
    /// default version (2). This can only be done for Null, Array, or Hash
    /// nodes.
    #[cfg(all(feature = "alloc", feature = "byml"))]
    pub fn to_binary(&self, endian: Endian) -> Vec<u8> {
        self.to_binary_vec(endian, 2)
            .expect("BYML should serialize to binary without error")
    }

    /// Serialize the document to BYML with the specified endianness and
    /// version number. This can only be done for Null, Array, or Hash nodes.
    #[cfg(all(feature = "alloc", feature = "byml"))]
    pub fn to_binary_with_version(&self, endian: Endian, version: u16) -> Vec<u8> {
        self.to_binary_vec(endian, version)
            .expect("BYML should serialize to binary without error")
    }

    /// Serialize the document into an owned byte vector. Available under
    /// `alloc`; under `std` this is also used by [`Byml::write`].
    #[cfg(all(feature = "alloc", feature = "byml"))]
    fn to_binary_vec(&self, endian: Endian, version: u16) -> Result<Vec<u8>> {
        if !is_valid_version(version) {
            return Err(Error::InvalidData("Unsupported BYML version (2-4 only)"));
        }

        if !matches!(
            self,
            Byml::Map(_) | Byml::HashMap(_) | Byml::ValueHashMap(_) | Byml::Array(_) | Byml::Null
        ) {
            return Err(Error::TypeError(
                self.type_name(),
                "Map, HashMap, ValueHashMap, Array, or Null",
            ));
        }

        let mut ctx = WriteContext::new(self, VecWriter::new(), endian);
        ctx.writer
            .write_u8(if endian == Endian::Little { b'Y' } else { b'B' })?;
        ctx.writer
            .write_u8(if endian == Endian::Little { b'B' } else { b'Y' })?;
        ctx.writer.write_u16(version, endian)?;
        ctx.writer.write_u32(0, endian)?; // Hash key table offset
        ctx.writer.write_u32(0, endian)?; // String table offset
        ctx.writer.write_u32(0, endian)?; // Root node offset

        if let &Byml::Null = self {
            return Ok(ctx.writer.into_inner());
        }

        if !ctx.hash_key_table.is_empty() {
            let pos = ctx.writer.stream_position() as u32;
            ctx.write_u32_at(0x4, pos, endian)?;
            ctx.write_string_table(ctx.hash_key_table.clone())?;
        }

        if !ctx.string_table.is_empty() {
            let pos = ctx.writer.stream_position() as u32;
            ctx.write_u32_at(0x8, pos, endian)?;
            ctx.write_string_table(ctx.string_table.clone())?;
        }

        let pos = ctx.writer.stream_position() as u32;
        ctx.write_u32_at(0xC, pos, endian)?;
        ctx.align()?;
        ctx.write_container_node(self)?;
        ctx.align()?;
        Ok(ctx.writer.into_inner())
    }
}

struct NonInlineNode<'a> {
    data:   &'a Byml,
    offset: u32,
}

#[derive(Debug, Default)]
struct StringTable<'a> {
    table: HashMap<&'a String, u32, FxBuildHasher>,
    sorted_strings: Vec<&'a String>,
}

impl<'a> StringTable<'a> {
    #[inline]
    fn add<'b>(&'b mut self, s: &'a String) {
        self.table.insert(s, 0);
    }

    #[inline]
    fn get_index(&self, s: &String) -> u32 {
        self.table
            .get(s)
            .copied()
            .expect("string table entry should have an index")
    }

    fn build(&mut self) {
        self.sorted_strings = self.table.keys().copied().collect();
        self.sorted_strings.sort();
        self.table = self
            .sorted_strings
            .iter()
            .enumerate()
            .map(|(i, s)| (*s, i as u32))
            .collect::<HashMap<&'a String, u32, FxBuildHasher>>();
    }

    #[inline]
    fn len(&self) -> usize {
        self.table.len()
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.table.is_empty()
    }
}

struct WriteContext<'a> {
    writer: VecWriter,
    endian: Endian,
    hash_key_table: Rc<StringTable<'a>>,
    string_table: Rc<StringTable<'a>>,
    non_inline_node_data: HashMap<&'a Byml, u32, FxBuildHasher>,
}

impl<'a> WriteContext<'a> {
    fn new(byml: &'a Byml, writer: VecWriter, endian: Endian) -> Self {
        let mut non_inline_node_count = 0;
        let mut string_table = StringTable::default();
        let mut hash_key_table = StringTable::default();
        fn traverse<'b>(
            byml: &'b Byml,
            count: &mut usize,
            string_table: &mut StringTable<'b>,
            hash_key_table: &mut StringTable<'b>,
        ) {
            match byml {
                Byml::String(s) => {
                    string_table.add(s);
                }
                Byml::Array(arr) => {
                    for node in arr.iter() {
                        traverse(node, count, string_table, hash_key_table);
                    }
                }
                Byml::Map(hash) => {
                    for (key, node) in hash.iter() {
                        hash_key_table.add(key);
                        traverse(node, count, string_table, hash_key_table);
                    }
                }
                Byml::HashMap(hash) => {
                    for node in hash.values() {
                        traverse(node, count, string_table, hash_key_table);
                    }
                }
                Byml::ValueHashMap(hash) => {
                    for (node, _) in hash.values() {
                        traverse(node, count, string_table, hash_key_table);
                    }
                }
                Byml::BinaryData(_)
                | Byml::FileData(_)
                | Byml::I64(_)
                | Byml::U64(_)
                | Byml::Double(_) => {}
                _ => return,
            }
            *count += 1;
        }
        traverse(
            byml,
            &mut non_inline_node_count,
            &mut string_table,
            &mut hash_key_table,
        );
        string_table.build();
        hash_key_table.build();
        WriteContext {
            writer,
            endian,
            hash_key_table: Rc::new(hash_key_table),
            string_table: Rc::new(string_table),
            non_inline_node_data: HashMap::with_capacity_and_hasher(
                non_inline_node_count,
                FxBuildHasher,
            ),
        }
    }

    #[inline(always)]
    fn align(&mut self) -> Result<()> {
        self.writer.align();
        Ok(())
    }

    #[inline(always)]
    fn write_u32_at(&mut self, offset: u32, val: u32, endian: Endian) -> Result<()> {
        self.writer.write_u32_at(offset, val, endian)?;
        Ok(())
    }

    fn write_value_node(&mut self, node: &Byml) -> Result<()> {
        match node {
            Byml::Null => self.writer.write_u32(0, self.endian)?,
            Byml::String(s) => {
                self.writer
                    .write_u32(self.string_table.get_index(s), self.endian)?
            }
            Byml::BinaryData(data) => {
                self.writer.write_u32(data.len() as u32, self.endian)?;
                self.writer.put_slice(data)?;
            }
            Byml::FileData(data) => {
                self.writer.write_u32(data.len() as u32, self.endian)?;
                self.writer.write_u32(0x1000u32, self.endian)?; // unknown
                self.writer.put_slice(data)?;
            }
            Byml::Bool(b) => self.writer.write_u32(*b as u32, self.endian)?,
            Byml::I32(i) => self.writer.write_u32(*i as u32, self.endian)?,
            Byml::U32(u) => self.writer.write_u32(*u, self.endian)?,
            Byml::Float(f) => self.writer.write_u32(f.to_bits(), self.endian)?,
            Byml::I64(i) => self.writer.write_u64(*i as u64, self.endian)?,
            Byml::U64(u) => self.writer.write_u64(*u, self.endian)?,
            Byml::Double(d) => self.writer.write_u64(d.to_bits(), self.endian)?,
            _ => return Err(Error::InvalidData("Invalid value node type")),
        }
        Ok(())
    }

    fn write_container_node<'b>(&'b mut self, node: &'a Byml) -> Result<()> {
        let mut non_inline_nodes = Vec::new();

        #[inline]
        fn write_container_item<'parent>(
            ctx: &mut WriteContext<'parent>,
            item: &'parent Byml,
            non_inline_nodes: &mut Vec<NonInlineNode<'parent>>,
        ) -> Result<()> {
            if item.is_non_inline_type() {
                non_inline_nodes.push(NonInlineNode {
                    data:   item,
                    offset: ctx.writer.stream_position() as u32,
                });
                ctx.writer.write_u32(0, ctx.endian)?;
            } else {
                ctx.write_value_node(item)?;
            }
            Ok(())
        }

        match node {
            Byml::Array(arr) => {
                non_inline_nodes.reserve(arr.len());
                self.writer.write_u8(borrow::TAG_ARRAY)?;
                self.writer.write_u24(arr.len() as u32, self.endian)?;
                let types_pos = self.writer.stream_position() as u32;
                self.writer.seek((types_pos as u64) + arr.len() as u64)?;
                self.align()?;
                for (i, item) in arr.iter().enumerate() {
                    self.writer
                        .put_slice_at(types_pos as u64 + i as u64, &[item.get_node_type() as u8])?;
                    write_container_item(self, item, &mut non_inline_nodes)?;
                }
            }
            Byml::Map(map) => {
                non_inline_nodes.reserve(map.len());
                self.writer.write_u8(borrow::TAG_MAP)?;
                self.writer.write_u24(map.len() as u32, self.endian)?;
                let sorted = map.iter().collect::<BTreeMap<_, _>>();
                for (key, item) in sorted {
                    self.writer
                        .write_u24(self.hash_key_table.get_index(key), self.endian)?;
                    self.writer.write_u8(item.get_node_type() as u8)?;
                    write_container_item(self, item, &mut non_inline_nodes)?;
                }
            }
            Byml::HashMap(hash) => {
                non_inline_nodes.reserve(hash.len());
                self.writer.write_u8(borrow::TAG_HASH_MAP)?;
                self.writer.write_u24(hash.len() as u32, self.endian)?;
                let sorted = hash.iter().collect::<BTreeMap<_, _>>();
                for (hash, item) in &sorted {
                    self.writer.write_u32(**hash, self.endian)?;
                    write_container_item(self, item, &mut non_inline_nodes)?;
                }
                for item in sorted.values() {
                    self.writer.write_u8(item.get_node_type() as u8)?;
                }
                self.align()?;
            }
            Byml::ValueHashMap(hash) => {
                non_inline_nodes.reserve(hash.len());
                self.writer.write_u8(borrow::TAG_VALUE_HASH_MAP)?;
                self.writer.write_u24(hash.len() as u32, self.endian)?;
                let sorted = hash.iter().collect::<BTreeMap<_, _>>();
                for (hash, (item, unknown)) in &sorted {
                    write_container_item(self, item, &mut non_inline_nodes)?;
                    self.writer.write_u32(**hash, self.endian)?;
                    self.writer.write_u32(*unknown, self.endian)?;
                }
                for (item, _) in sorted.values() {
                    self.writer.write_u8(item.get_node_type() as u8)?;
                }
                self.align()?;
            }
            _ => {
                return Err(Error::InvalidData("Invalid container node type"));
            }
        }

        for node in non_inline_nodes {
            self.align()?;
            if let Some(pos) = self.non_inline_node_data.get(&node.data).copied() {
                self.write_u32_at(node.offset, pos, self.endian)?;
            } else {
                let offset = self.writer.stream_position() as u32;
                self.write_u32_at(node.offset, offset, self.endian)?;
                self.non_inline_node_data.insert(node.data, offset);
                match node.data {
                    Byml::Array(_) | Byml::Map(_) | Byml::HashMap(_) | Byml::ValueHashMap(_) => {
                        self.write_container_node(node.data)?;
                    }
                    _ => self.write_value_node(node.data)?,
                }
            }
        }

        Ok(())
    }

    fn write_string_table(&mut self, table: Rc<StringTable<'_>>) -> Result<()> {
        let start = self.writer.stream_position() as u32;
        self.writer.write_u8(borrow::TAG_STRING_TABLE)?;
        self.writer.write_u24(table.len() as u32, self.endian)?;

        let offset_table_offset = self.writer.stream_position() as u32;
        self.writer
            .seek((offset_table_offset as usize + 0x4 * (table.len() + 1)) as u64)?;

        let mut pos;
        for (i, string_) in table.sorted_strings.iter().enumerate() {
            pos = self.writer.stream_position() as u32;
            self.write_u32_at(
                (offset_table_offset as usize + 0x4 * i) as u32,
                pos - start,
                self.endian,
            )?;
            self.writer.put_slice(string_.as_bytes())?;
            self.writer.write_u8(0)?;
        }

        let end = self.writer.stream_position() as u32;
        self.write_u32_at(
            (offset_table_offset as usize + 0x4 * table.len()) as u32,
            end - start,
            self.endian,
        )?;
        self.align()
    }
}

/// In-memory binary sink with random-access patching; no `std::io` required.
struct VecWriter {
    buf: Vec<u8>,
    pos: u64,
}

impl VecWriter {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            pos: 0,
        }
    }

    fn stream_position(&self) -> u64 {
        self.pos
    }

    fn seek(&mut self, pos: u64) -> Result<()> {
        self.pos = pos;
        Ok(())
    }

    fn write_u8(&mut self, v: u8) -> Result<()> {
        self.put_slice(&[v])
    }

    fn write_u24(&mut self, v: u32, endian: Endian) -> Result<()> {
        let bytes = match endian {
            Endian::Little => [v as u8, (v >> 8) as u8, (v >> 16) as u8],
            Endian::Big => [(v >> 16) as u8, (v >> 8) as u8, v as u8],
        };
        self.put_slice(&bytes)
    }

    fn write_u16(&mut self, v: u16, endian: Endian) -> Result<()> {
        self.put_slice(&match endian {
            Endian::Little => v.to_le_bytes(),
            Endian::Big => v.to_be_bytes(),
        })
    }

    fn write_u32(&mut self, v: u32, endian: Endian) -> Result<()> {
        self.put_slice(&match endian {
            Endian::Little => v.to_le_bytes(),
            Endian::Big => v.to_be_bytes(),
        })
    }

    fn write_u32_at(&mut self, offset: u32, val: u32, endian: Endian) -> Result<()> {
        self.put_slice_at(offset as u64, &match endian {
            Endian::Little => val.to_le_bytes(),
            Endian::Big => val.to_be_bytes(),
        })
    }

    fn write_u64(&mut self, v: u64, endian: Endian) -> Result<()> {
        self.put_slice(&match endian {
            Endian::Little => v.to_le_bytes(),
            Endian::Big => v.to_be_bytes(),
        })
    }

    /// Appends `slice` at the current position, extending (zero-filling) the
    /// buffer when necessary, and advances the position.
    fn put_slice(&mut self, slice: &[u8]) -> Result<()> {
        let end = self
            .pos
            .checked_add(slice.len() as u64)
            .ok_or(Error::InvalidData("BYML writer position overflow"))? as usize;
        if self.buf.len() < end {
            self.buf.resize(end, 0);
        }
        self.buf[self.pos as usize..end].copy_from_slice(slice);
        self.pos = end as u64;
        Ok(())
    }

    /// Writes `slice` at an absolute `offset` without moving the position.
    fn put_slice_at(&mut self, offset: u64, slice: &[u8]) -> Result<()> {
        let end = offset
            .checked_add(slice.len() as u64)
            .ok_or(Error::InvalidData("BYML writer position overflow"))? as usize;
        if self.buf.len() < end {
            self.buf.resize(end, 0);
        }
        self.buf[offset as usize..end].copy_from_slice(slice);
        Ok(())
    }

    fn align(&mut self) {
        let target = align(self.pos as u32, 4) as usize;
        if self.buf.len() < target {
            self.buf.resize(target, 0);
        }
        self.pos = target as u64;
    }

    fn into_inner(self) -> Vec<u8> {
        self.buf
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn binary_roundtrip() {
        println!("{}", std::mem::size_of::<Map>());
        #[cfg(miri)]
        let files = &FILES[FILES.len() - 1..];
        #[cfg(not(miri))]
        let files = FILES;
        for file in files {
            println!("{file}");
            let bytes =
                std::fs::read(std::path::Path::new("test/byml").join([file, ".byml"].join("")))
                    .unwrap();
            let byml = Byml::from_binary(bytes).unwrap();
            let new_le_bytes = byml.to_binary(Endian::Little);
            let mut new_byml = Byml::from_binary(new_le_bytes.clone()).unwrap();
            assert_eq!(byml, new_byml);
            let new_be_bytes = byml.to_binary(Endian::Big);
            new_byml = Byml::from_binary(new_be_bytes).unwrap();
            assert_eq!(byml, new_byml);
            // Writer determinism: re-serializing must be byte-stable.
            assert_eq!(byml.to_binary(Endian::Little), new_le_bytes);
        }
    }
}
