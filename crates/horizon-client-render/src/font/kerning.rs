//! Kerning pairs of a TrueType provider that asks for `"kerning": true` (not vanilla).
//!
//! Such a provider keeps its advances in fractional pixels and moves a glyph by the pair's
//! adjustment from the font: the `kern` feature of GPOS (pair positioning, by glyph or by class),
//! else the legacy `kern` table. A provider without the key keeps vanilla's whole-pixel advances
//! and no pairs, so every vanilla font lays out exactly as before.
//!
//! A font file is untrusted input (a server's resource pack ships it), so everything read from it
//! is bounded and fails closed: a table over a cap gives that font no pairs, never a panic and
//! never unbounded work or memory. The caps below are far above what real fonts have; the work of
//! one pair lookup is at most [`MAX_SUBTABLES`] binary searches, whatever the file says.
//!
//! Nothing is leaked: a font's pair tables are owned by the providers that use it, found again by
//! content while one of them lives (a reload of the same file shares them), and freed with the
//! last one. A glyph names its table by a [`KernId`], which stops resolving once the table is gone.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, RwLock, Weak},
};
use ttf_parser::{GlyphId, RawFace, RawFaceTables, Tag, gpos::PositioningSubtable};

/// Largest `GPOS` or `kern` table read, in bytes (real ones are a few hundred KB at most).
const MAX_TABLE_BYTES: usize = 4 << 20;
/// Feature records walked in `GPOS`.
const MAX_FEATURES: u16 = 4096;
/// Distinct kerning lookups of one font, and lookup indices one feature may list.
const MAX_LOOKUPS: usize = 64;
/// Subtables of one lookup, and of all the kerning lookups of a font together: what one pair
/// lookup walks at most.
const MAX_LOOKUP_SUBTABLES: u16 = 128;
const MAX_SUBTABLES: usize = 512;
/// Subtables of the legacy `kern` table.
const MAX_KERN_SUBTABLES: usize = 64;
/// Fonts with pair tables alive at once; one more has no pairs.
const MAX_FONTS: usize = 64;
/// Pairs remembered per font.
const MAX_PAIRS: usize = 1 << 16;

/// Where a font's pair table lives in the registry; it stops resolving when the table is freed
/// (a slot is reused with the next generation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KernId {
    slot: u32,
    generation: u32,
}

/// The tables of a font that pair lookups read, as borrowed bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Raw<'a> {
    head: &'a [u8],
    hhea: &'a [u8],
    maxp: &'a [u8],
    gpos: Option<&'a [u8]>,
    kern: Option<&'a [u8]>,
}

impl<'a> Raw<'a> {
    /// The tables of a font file; `None` when it lacks one of the three every face needs, or
    /// a pair table is over the size cap.
    fn of(data: &'a [u8]) -> Option<Self> {
        let face = RawFace::parse(data, 0).ok()?;
        let table = |tag: &[u8; 4]| face.table(Tag::from_bytes(tag));
        let sized = |bytes: Option<&'a [u8]>| bytes.filter(|bytes| bytes.len() <= MAX_TABLE_BYTES);
        let (gpos, kern) = (table(b"GPOS"), table(b"kern"));
        if gpos.is_some_and(|t| t.len() > MAX_TABLE_BYTES)
            || kern.is_some_and(|t| t.len() > MAX_TABLE_BYTES)
        {
            // Hostile or absurd: no pairs at all for this font.
            return None;
        }
        Some(Self {
            head: table(b"head")?,
            hhea: table(b"hhea")?,
            maxp: table(b"maxp")?,
            gpos: sized(gpos),
            kern: sized(kern),
        })
    }

    fn face(&self) -> Option<ttf_parser::Face<'a>> {
        ttf_parser::Face::from_raw_tables(RawFaceTables {
            head: self.head,
            hhea: self.hhea,
            maxp: self.maxp,
            gpos: self.gpos,
            kern: self.kern,
            ..RawFaceTables::default()
        })
        .ok()
    }
}

/// What a font's pair tables came out as after the checks: owned bytes (only the tables that
/// are used) and the kerning lookups of `GPOS` in the order they apply.
struct Checked {
    head: Vec<u8>,
    hhea: Vec<u8>,
    maxp: Vec<u8>,
    gpos: Option<Vec<u8>>,
    kern: Option<Vec<u8>>,
    lookups: Vec<u16>,
}

impl Checked {
    /// Checks the font's pair tables against the caps; `None` when it has no usable pair.
    fn of(raw: &Raw<'_>) -> Option<Self> {
        let face = raw.face()?;
        let tables = face.tables();
        let lookups = match (tables.gpos, raw.gpos) {
            (Some(gpos), Some(bytes)) => kern_lookups(gpos, bytes).unwrap_or_default(),
            _ => Vec::new(),
        };
        // The legacy table answers only where GPOS has no kerning lookup.
        let kern_ok = lookups.is_empty()
            && tables.kern.is_some_and(|kern| {
                kern.subtables
                    .into_iter()
                    .take(MAX_KERN_SUBTABLES + 1)
                    .count()
                    <= MAX_KERN_SUBTABLES
            });
        if lookups.is_empty() && !kern_ok {
            return None;
        }
        Some(Self {
            head: raw.head.to_vec(),
            hhea: raw.hhea.to_vec(),
            maxp: raw.maxp.to_vec(),
            gpos: raw.gpos.filter(|_| !lookups.is_empty()).map(<[u8]>::to_vec),
            kern: raw.kern.filter(|_| kern_ok).map(<[u8]>::to_vec),
            lookups,
        })
    }
}

/// The distinct lookups of the font's `kern` features that hold pair adjustments, ascending.
/// `None` when the table is over a cap: too many features, lookups or subtables.
fn kern_lookups(
    gpos: ttf_parser::opentype_layout::LayoutTable<'_>,
    bytes: &[u8],
) -> Option<Vec<u16>> {
    if gpos.features.len() > MAX_FEATURES {
        return None;
    }
    let tag = Tag::from_bytes(b"kern");
    let mut lookups: Vec<u16> = Vec::new();
    for i in 0..gpos.features.len() {
        let Some(feature) = gpos.features.get(i).filter(|feature| feature.tag == tag) else {
            continue;
        };
        // Features of a hostile font can overlap (many records over one feature with tens of
        // thousands of indices), so the cap is checked before anything is read from the list.
        if usize::from(feature.lookup_indices.len()) > MAX_LOOKUPS {
            return None;
        }
        for index in feature.lookup_indices {
            if !lookups.contains(&index) {
                lookups.push(index);
            }
        }
        if lookups.len() > MAX_LOOKUPS {
            return None;
        }
    }
    lookups.sort_unstable();
    let count = gpos.lookups.len();
    let mut subtables = 0usize;
    let mut kept = Vec::with_capacity(lookups.len());
    for index in lookups {
        let Some(lookup) = (index < count).then(|| gpos.lookups.get(index)).flatten() else {
            continue;
        };
        let n = lookup.subtables.len();
        if n > MAX_LOOKUP_SUBTABLES {
            return None;
        }
        if !is_pair_lookup(bytes, index, n) {
            continue;
        }
        subtables += usize::from(n);
        if subtables > MAX_SUBTABLES {
            return None;
        }
        kept.push(index);
    }
    Some(kept)
}

fn be16(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
}

/// Whether GPOS lookup `index` (with `subtables` subtables) positions pairs, read from the raw
/// bytes: type 2, or type 9 (extension) whose every subtable holds a type 2 one. ttf-parser's own
/// extension reader follows an extension that names type 9 again (offset 0 included) without a
/// bound, which would overflow the stack, so such a lookup is never handed to it.
fn is_pair_lookup(gpos: &[u8], index: u16, subtables: u16) -> bool {
    let check = || -> Option<bool> {
        let list = be16(gpos, 8)?;
        let lookup =
            list.checked_add(be16(gpos, list.checked_add(2 + 2 * usize::from(index))?)?)?;
        match be16(gpos, lookup)? {
            2 => Some(true),
            9 => {
                for i in 0..usize::from(subtables) {
                    let ext = lookup.checked_add(be16(gpos, lookup + 6 + 2 * i)?)?;
                    // Format 1, holding a pair adjustment.
                    if be16(gpos, ext)? != 1 || be16(gpos, ext + 2)? != 2 {
                        return Some(false);
                    }
                }
                Some(true)
            }
            _ => Some(false),
        }
    };
    check().unwrap_or(false)
}

/// The pairs of one font file, found on first use and kept while a provider uses the font.
pub struct Kerning {
    id: KernId,
    tables: Checked,
    pairs: Mutex<HashMap<(u16, u16), i16>>,
}

impl std::fmt::Debug for Kerning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Kerning({} lookups)", self.tables.lookups.len())
    }
}

impl Kerning {
    pub(super) fn id(&self) -> KernId {
        self.id
    }

    fn raw(&self) -> Raw<'_> {
        Raw {
            head: &self.tables.head,
            hhea: &self.tables.hhea,
            maxp: &self.tables.maxp,
            gpos: self.tables.gpos.as_deref(),
            kern: self.tables.kern.as_deref(),
        }
    }

    /// The pair's horizontal adjustment in font units (negative pulls the glyphs together).
    pub fn pair(&self, left: u16, right: u16) -> i16 {
        let key = (left, right);
        if let Ok(pairs) = self.pairs.lock()
            && let Some(&units) = pairs.get(&key)
        {
            return units;
        }
        let units = self.find(GlyphId(left), GlyphId(right));
        if let Ok(mut pairs) = self.pairs.lock() {
            if pairs.len() >= MAX_PAIRS {
                pairs.clear();
            }
            pairs.insert(key, units);
        }
        units
    }

    fn find(&self, left: GlyphId, right: GlyphId) -> i16 {
        let Some(face) = self.raw().face() else {
            return 0;
        };
        let tables = face.tables();
        if let Some(gpos) = tables.gpos {
            // Each lookup applies in turn; inside one, the first subtable holding the pair wins.
            // The lookups and their subtables were counted against the caps when the font loaded.
            let mut total = 0i32;
            for &index in &self.tables.lookups {
                let Some(lookup) = gpos.lookups.get(index) else {
                    continue;
                };
                for subtable in lookup
                    .subtables
                    .into_iter::<PositioningSubtable>()
                    .take(usize::from(MAX_LOOKUP_SUBTABLES))
                {
                    let PositioningSubtable::Pair(pair) = subtable else {
                        continue;
                    };
                    if let Some(units) = pair_units(pair, left, right) {
                        total += i32::from(units);
                        break;
                    }
                }
            }
            return total.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        }
        if let Some(kern) = tables.kern {
            for subtable in kern.subtables.into_iter().take(MAX_KERN_SUBTABLES) {
                if subtable.horizontal
                    && !subtable.variable
                    && !subtable.has_cross_stream
                    && let Some(units) = subtable.glyphs_kerning(left, right)
                {
                    return units;
                }
            }
        }
        0
    }
}

/// A pair positioning subtable's advance change for `left` followed by `right`.
fn pair_units(
    pair: ttf_parser::gpos::PairAdjustment<'_>,
    left: GlyphId,
    right: GlyphId,
) -> Option<i16> {
    use ttf_parser::gpos::PairAdjustment;
    match pair {
        PairAdjustment::Format1 { coverage, sets } => {
            let set = sets.get(coverage.get(left)?)?;
            let (first, _) = set.get(right)?;
            Some(first.x_advance)
        }
        PairAdjustment::Format2 {
            coverage,
            classes,
            matrix,
        } => {
            coverage.get(left)?;
            let (first, _) = matrix.get((classes.0.get(left), classes.1.get(right)))?;
            Some(first.x_advance)
        }
    }
}

struct Slot {
    generation: u32,
    table: Weak<Kerning>,
}

/// The pair tables alive, by slot. A slot of a freed table is reused by the next font.
struct Registry {
    slots: RwLock<Vec<Slot>>,
}

impl Registry {
    const fn new() -> Self {
        Self {
            slots: RwLock::new(Vec::new()),
        }
    }

    /// The pair table of a font file: the live one of the same tables, else a new one.
    /// `None` when the font has no usable pair or too many fonts are alive.
    fn table_for(&self, data: &[u8]) -> Option<Arc<Kerning>> {
        let raw = Raw::of(data)?;
        if raw.gpos.is_none() && raw.kern.is_none() {
            return None;
        }
        let mut slots = self.slots.write().unwrap_or_else(PoisonError::into_inner);
        // A resource reload loads the same file again: it shares the table of the one alive.
        if let Some(table) = slots
            .iter()
            .filter_map(|slot| slot.table.upgrade())
            .find(|table| table.raw() == raw)
        {
            return Some(table);
        }
        let tables = Checked::of(&raw)?;
        let index = match slots.iter().position(|slot| slot.table.strong_count() == 0) {
            Some(index) => index,
            None if slots.len() < MAX_FONTS => {
                slots.push(Slot {
                    generation: 0,
                    table: Weak::new(),
                });
                slots.len() - 1
            }
            None => return None,
        };
        let slot = &mut slots[index];
        slot.generation = slot.generation.wrapping_add(1);
        let table = Arc::new(Kerning {
            id: KernId {
                slot: index as u32,
                generation: slot.generation,
            },
            tables,
            pairs: Mutex::new(HashMap::new()),
        });
        slot.table = Arc::downgrade(&table);
        Some(table)
    }

    /// The table `id` names, while it is alive.
    fn resolve(&self, id: KernId) -> Option<Arc<Kerning>> {
        let slots = self.slots.read().unwrap_or_else(PoisonError::into_inner);
        let slot = slots.get(id.slot as usize)?;
        (slot.generation == id.generation)
            .then(|| slot.table.upgrade())
            .flatten()
    }
}

static REGISTRY: Registry = Registry::new();

/// The pair table of a font file. The provider keeps the `Arc`; the table lives as long as some
/// provider (or reload of one) uses the font.
pub(super) fn table_for(data: &[u8]) -> Option<Arc<Kerning>> {
    REGISTRY.table_for(data)
}

/// What a glyph of a `"kerning": true` provider needs to be laid out: its glyph in the font,
/// the GUI pixels one font unit is, and the step glyphs are placed on.
#[derive(Clone, Copy, Debug)]
pub struct KernRef {
    table: Option<KernId>,
    gid: u16,
    unit: f32,
    /// A GUI pixel's part one screen pixel is: the glyph's bitmap is drawn on this grid.
    pub snap: f32,
}

impl KernRef {
    pub(super) fn new(table: Option<KernId>, gid: u16, unit: f32, snap: f32) -> Self {
        Self {
            table,
            gid,
            unit,
            snap,
        }
    }

    /// The gap, in GUI pixels, added between this glyph and the one after it. Only two glyphs of
    /// one font have a pair.
    pub fn to(self, next: KernRef) -> f32 {
        match (self.table, next.table) {
            (Some(a), Some(b)) if a == b => REGISTRY.resolve(a).map_or(0.0, |table| {
                f32::from(table.pair(self.gid, next.gid)) * self.unit
            }),
            _ => 0.0,
        }
    }

    /// `x` moved to the nearest whole screen pixel.
    pub fn snapped(self, x: f32) -> f32 {
        if self.snap > 0.0 {
            (x / self.snap).round() * self.snap
        } else {
            x
        }
    }
}

#[cfg(test)]
mod tests;
