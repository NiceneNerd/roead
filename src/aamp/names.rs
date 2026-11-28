use std::{
    borrow::Cow,
    collections::HashMap,
    fmt,
    ops::Deref,
    sync::{Arc, LazyLock},
};

use rustc_hash::FxBuildHasher;

static NAMES: &str = include_str!("../../data/botw_hashed_names.txt");
static NUMBERED_NAMES: &str = include_str!("../../data/botw_numbered_names.txt");

type FxMap<K, V> = HashMap<K, V, FxBuildHasher>;

mod crc {
    const POLY: u32 = 0xEDB8_8320;

    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 1 == 1 { (c >> 1) ^ POLY } else { c >> 1 };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };

    /// Every table entry has a distinct top byte, so the entry a step used can
    /// be recovered from the state it produced.
    const INVERSE: [u8; 256] = {
        let mut inverse = [0; 256];
        let mut i = 0;
        while i < 256 {
            inverse[(TABLE[i] >> 24) as usize] = i as u8;
            i += 1;
        }
        inverse
    };

    /// CRC-32 register before the final xor. Distinct from a finished hash so
    /// the two can't be mixed up.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(super) struct Raw(u32);

    impl Raw {
        pub(super) const INIT: Self = Self(!0);

        pub(super) const fn from_hash(hash: u32) -> Self {
            Self(!hash)
        }

        pub(super) const fn finish(self) -> u32 {
            !self.0
        }

        pub(super) const fn feed(self, bytes: &[u8]) -> Self {
            let mut state = self.0;
            let mut i = 0;
            while i < bytes.len() {
                state = (state >> 8) ^ TABLE[((state ^ bytes[i] as u32) & 0xFF) as usize];
                i += 1;
            }
            Self(state)
        }

        /// The state from which `feed(bytes)` arrives at `self`.
        pub(super) const fn unfeed(self, bytes: &[u8]) -> Self {
            let mut state = self.0;
            let mut i = bytes.len();
            while i > 0 {
                i -= 1;
                let entry = INVERSE[(state >> 24) as usize] as u32;
                state = ((state ^ TABLE[entry as usize]) << 8) | (entry ^ bytes[i] as u32);
            }
            Self(state)
        }
    }

    pub(super) const fn hash_name(name: &str) -> u32 {
        Raw::INIT.feed(name.as_bytes()).finish()
    }
}

use crc::{Raw, hash_name};

/// A resolved AAMP name.
///
/// Borrowed names point into static data or caller-provided strings. Shared
/// names are owned by the name table, so reading one never copies the string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameRef<'a> {
    /// A name borrowed from static data or from the caller.
    Borrowed(&'a str),
    /// A name owned by the name table.
    Shared(Arc<str>),
}

impl Deref for NameRef<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Borrowed(s) => s,
            Self::Shared(s) => s,
        }
    }
}

impl AsRef<str> for NameRef<'_> {
    fn as_ref(&self) -> &str {
        self
    }
}

impl fmt::Display for NameRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

impl PartialEq<str> for NameRef<'_> {
    fn eq(&self, other: &str) -> bool {
        **self == *other
    }
}

impl PartialEq<&str> for NameRef<'_> {
    fn eq(&self, other: &&str) -> bool {
        **self == **other
    }
}

/// Decimal digits of a number, zero-padded to a minimum width.
struct Digits {
    buf:   [u8; 20],
    start: usize,
}

impl Digits {
    fn new(mut n: usize, width: u8) -> Self {
        let mut buf = [b'0'; 20];
        let mut start = buf.len();
        loop {
            start -= 1;
            buf[start] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        Self {
            buf,
            start: start.min(buf.len() - width as usize),
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[self.start..]
    }
}

impl fmt::Display for Digits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Only ASCII digits are ever written.
        f.write_str(core::str::from_utf8(self.as_bytes()).map_err(|_| fmt::Error)?)
    }
}

/// `prefix` + zero-padded number + `suffix`, parsed from a printf-style line.
struct Template {
    prefix: &'static str,
    suffix: &'static str,
    width:  u8,
}

impl Template {
    fn parse(line: &'static str) -> Option<Self> {
        const SPECS: [(&str, u8); 6] = [
            ("%d", 1),
            ("%02d", 2),
            ("%03d", 3),
            ("%04d", 4),
            ("%u", 1),
            ("%02u", 2),
        ];
        SPECS.iter().find_map(|&(spec, width)| {
            let (prefix, suffix) = line.split_once(spec)?;
            Some(Self {
                prefix,
                suffix,
                width,
            })
        })
    }
}

/// Templates sharing a number width and suffix, keyed by the CRC state after
/// their prefix. CRC-32 is invertible, so a target hash can be walked backwards
/// through a candidate `number + suffix` and looked up here, instead of hashing
/// every template with every candidate number.
struct Group {
    width: u8,
    suffix: &'static str,
    by_prefix_state: FxMap<Raw, &'static str>,
}

struct NumberedIndex(Vec<Group>);

impl NumberedIndex {
    fn build(lines: &'static str) -> Self {
        let mut groups = Vec::<Group>::new();
        for Template {
            prefix,
            suffix,
            width,
        } in lines.lines().filter_map(Template::parse)
        {
            let at = groups
                .iter()
                .position(|g| g.width == width && g.suffix == suffix)
                .unwrap_or_else(|| {
                    groups.push(Group {
                        width,
                        suffix,
                        by_prefix_state: FxMap::default(),
                    });
                    groups.len() - 1
                });
            groups[at]
                .by_prefix_state
                .entry(Raw::INIT.feed(prefix.as_bytes()))
                .or_insert(prefix);
        }
        Self(groups)
    }

    /// A numbered name below `limit` that hashes to `hash`.
    fn resolve(&self, hash: u32, limit: usize) -> Option<String> {
        let target = Raw::from_hash(hash);
        self.0.iter().find_map(|group| {
            let before_suffix = target.unfeed(group.suffix.as_bytes());
            (0..limit).find_map(|n| {
                let digits = Digits::new(n, group.width);
                let prefix = group
                    .by_prefix_state
                    .get(&before_suffix.unfeed(digits.as_bytes()))?;
                Some(format!("{prefix}{digits}{}", group.suffix))
            })
        })
    }
}

static NUMBERED: LazyLock<NumberedIndex> = LazyLock::new(|| NumberedIndex::build(NUMBERED_NAMES));

/// Names from the game executable. Immutable, so lookups need no
/// synchronisation, and shared by every table that asks for them.
static BOTW: LazyLock<FxMap<u32, &'static str>> = LazyLock::new(|| {
    let mut map = FxMap::with_capacity_and_hasher(NAMES.lines().count(), FxBuildHasher);
    for line in NAMES.lines() {
        map.insert(hash_name(line), line);
    }
    map
});

/// Guess `{prefix}{n}` shapes derived from the parent's name at `index`.
fn guess_child(hash: u32, index: usize, prefix: &str) -> Option<String> {
    let base = Raw::INIT.feed(prefix.as_bytes());
    [
        (false, 1),
        (false, 2),
        (false, 3),
        (true, 1),
        (true, 2),
        (true, 3),
    ]
    .into_iter()
    .find_map(|(underscore, width)| {
        let sep = if underscore { "_" } else { "" };
        let digits = Digits::new(index, width);
        let found = base.feed(sep.as_bytes()).feed(digits.as_bytes()).finish() == hash;
        found.then(|| format!("{prefix}{sep}{digits}"))
    })
}

fn guess_from_parent(hash: u32, index: usize, parent: &str) -> Option<String> {
    guess_child(hash, index, parent)
        .or_else(|| guess_child(hash, index, "Children"))
        .or_else(|| guess_child(hash, index, "Child"))
        .or_else(|| {
            // Sometimes the parent name is plural and the object names are singular.
            ["s", "es", "List"]
                .into_iter()
                .filter_map(|suffix| parent.strip_suffix(suffix))
                .find_map(|singular| guess_child(hash, index, singular))
        })
}

/// A table of names that is used to recover original names in binary parameter
/// archives which store only name hashes.
///
/// Because binary parameter archives only store CRC32 hashes of structure
/// names, recovering the original names – which is useful for converting
/// archives to a human-readable format – requires the use of a name table.
///
/// When serializing to YAML, by default roead will use a table that contains
/// strings from Breath of the Wild’s executable.
pub struct NameTable<'a> {
    base:  Option<&'static FxMap<u32, &'static str>>,
    extra: scc::HashMap<u32, NameRef<'a>, FxBuildHasher>,
}

impl Default for NameTable<'_> {
    fn default() -> Self {
        Self::new(false)
    }
}

impl<'a> NameTable<'a> {
    /// Create a new name table, optionally including default BOTW strings.
    pub fn new(botw_strings: bool) -> NameTable<'a> {
        Self {
            base:  botw_strings.then(|| LazyLock::force(&BOTW)),
            extra: scc::HashMap::with_hasher(FxBuildHasher),
        }
    }

    /// Add a known string to the name table.
    pub fn add_name(&self, name: impl Into<Cow<'a, str>>) {
        let name = name.into();
        let hash = hash_name(&name);
        self.add_name_with_hash(name, hash);
    }

    /// Add a known string to the name table if you already know the hash (to
    /// avoid computing it).
    pub fn add_name_with_hash(&self, name: impl Into<Cow<'a, str>>, hash: u32) {
        if self.base.is_some_and(|base| base.contains_key(&hash)) {
            return;
        }
        let name = match name.into() {
            Cow::Borrowed(s) => NameRef::Borrowed(s),
            Cow::Owned(s) => NameRef::Shared(s.into()),
        };
        let _ = self.extra.entry(hash).or_insert(name);
    }

    /// Add a known string to the name table.
    pub fn add_name_str(&self, name: &'a str) {
        let hash = hash_name(name);
        self.add_name_with_hash(name, hash);
    }

    fn lookup(&self, hash: u32) -> Option<NameRef<'a>> {
        self.base
            .and_then(|base| base.get(&hash))
            .map(|&name| NameRef::Borrowed(name))
            .or_else(|| self.extra.read(&hash, |_, name| name.clone()))
    }

    /// Tries to guess the name that is associated with the given hash and index
    /// (of the parameter / object / list in its parent).
    ///
    /// The table is automatically updated with any newly found names if an
    /// index-based guess was necessary.
    pub fn get_name(&self, hash: u32, index: usize, parent_hash: u32) -> Option<NameRef<'a>> {
        self.lookup(hash)
            .or_else(|| self.discover(hash, index, parent_hash))
    }

    #[cold]
    fn discover(&self, hash: u32, index: usize, parent_hash: u32) -> Option<NameRef<'a>> {
        let found = self
            .lookup(parent_hash)
            .and_then(|parent| guess_from_parent(hash, index, &parent))
            .or_else(|| NUMBERED.resolve(hash, index + 2))?;
        let entry = self
            .extra
            .entry(hash)
            .or_insert(NameRef::Shared(found.into()));
        Some(entry.get().clone())
    }
}

static DEFAULT_NAME_TABLE: LazyLock<Arc<NameTable<'static>>> =
    LazyLock::new(|| Arc::new(NameTable::new(true)));

/// Returns the default instance of the name table, which is automatically
/// populated with Breath of the Wild strings. It is initialised on first use
/// and has interior mutability.
pub fn get_default_name_table() -> &'static LazyLock<Arc<NameTable<'static>>> {
    &DEFAULT_NAME_TABLE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_round_trips_and_matches_reference() {
        for name in [
            "The Abolition of Man",
            "AI",
            "Check_35",
            "カメラの画像の高さ",
        ] {
            let hash = crc::hash_name(name);
            assert_eq!(hash, super::super::hash_name(name));
            let raw = Raw::from_hash(hash);
            assert_eq!(raw.unfeed(name.as_bytes()).feed(name.as_bytes()), raw);
        }
    }

    #[test]
    fn digits_respect_the_padding_width() {
        assert_eq!(Digits::new(0, 2).to_string(), "00");
        assert_eq!(Digits::new(35, 1).to_string(), "35");
        assert_eq!(Digits::new(35, 3).to_string(), "035");
        assert_eq!(Digits::new(1234, 2).to_string(), "1234");
    }

    #[test]
    fn static_names_resolve_regardless_of_discovery_order() {
        let parts_hash = hash_name("PartsKey3");
        let tag_hash = hash_name("Tag0");
        assert_eq!(parts_hash, 2_651_362_409);
        assert_eq!(tag_hash, 542_845_746);

        let cold_parts = NameTable::new(true);
        assert_eq!(
            cold_parts.get_name(parts_hash, 1, 0).as_deref(),
            Some("PartsKey3")
        );
        let warm_parts = NameTable::new(true);
        assert_eq!(
            warm_parts.get_name(parts_hash, 3, 0).as_deref(),
            Some("PartsKey3")
        );
        assert_eq!(
            warm_parts.get_name(parts_hash, 1, 0).as_deref(),
            Some("PartsKey3")
        );

        let cold_tag = NameTable::new(true);
        assert_eq!(
            cold_tag.get_name(tag_hash, 0, 1_115_720_914).as_deref(),
            Some("Tag0")
        );
        let warm_tag = NameTable::new(true);
        let tags_hash = hash_name("Tags");
        assert_eq!(
            warm_tag.get_name(tag_hash, 0, tags_hash).as_deref(),
            Some("Tag0")
        );
        assert_eq!(
            warm_tag.get_name(tag_hash, 0, 1_115_720_914).as_deref(),
            Some("Tag0")
        );
    }

    #[test]
    fn numbered_names_resolve_by_hash() {
        for (name, index) in [("Check_35", 35), ("Name_10", 10)] {
            assert_eq!(
                NUMBERED.resolve(hash_name(name), index + 2).as_deref(),
                Some(name)
            );
        }
    }
}
