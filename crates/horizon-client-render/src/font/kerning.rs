//! Kerning pairs of a TrueType provider that asks for `"kerning": true` (not vanilla).
//!
//! Such a provider keeps its advances in fractional pixels and moves a glyph by the pair's
//! adjustment from the font: the `kern` feature of GPOS (pair positioning, by glyph or by class),
//! else the legacy `kern` table. A provider without the key keeps vanilla's whole-pixel advances
//! and no pairs, so every vanilla font lays out exactly as before.

use std::{
    collections::HashMap,
    hash::{Hash as _, Hasher as _},
    sync::{Mutex, OnceLock},
};
use ttf_parser::{GlyphId, gpos::PositioningSubtable};

/// Kerning lookups read per font, distinct fonts kept for the process, and pairs remembered per font.
const MAX_LOOKUPS: usize = 64;
const MAX_FONTS: usize = 64;
const MAX_PAIRS: usize = 1 << 16;

/// The pairs of one font file, found on first use and kept.
pub struct Kerning {
    data: Vec<u8>,
    /// Lookups of the font's `kern` features, in the order they apply.
    lookups: Vec<u16>,
    pairs: Mutex<HashMap<(u16, u16), i16>>,
}

impl std::fmt::Debug for Kerning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Kerning({} lookups)", self.lookups.len())
    }
}

impl Kerning {
    /// The font's kerning, `None` when it has no pair tables at all.
    fn new(data: &[u8]) -> Option<Self> {
        let face = ttf_parser::Face::parse(data, 0).ok()?;
        let tables = face.tables();
        let mut lookups: Vec<u16> = tables
            .gpos
            .map(|gpos| {
                let tag = ttf_parser::Tag::from_bytes(b"kern");
                (0..gpos.features.len())
                    .filter_map(|i| gpos.features.get(i))
                    .filter(|feature| feature.tag == tag)
                    .flat_map(|feature| feature.lookup_indices.into_iter())
                    .collect()
            })
            .unwrap_or_default();
        lookups.sort_unstable();
        lookups.dedup();
        // A font file is untrusted input: real fonts have a handful of kerning lookups.
        let count = tables.gpos.map_or(0, |gpos| gpos.lookups.len());
        lookups.retain(|&index| index < count);
        lookups.truncate(MAX_LOOKUPS);
        if lookups.is_empty() && tables.kern.is_none() {
            return None;
        }
        Some(Self {
            data: data.to_vec(),
            lookups,
            pairs: Mutex::new(HashMap::new()),
        })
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
        let Ok(face) = ttf_parser::Face::parse(&self.data, 0) else {
            return 0;
        };
        let tables = face.tables();
        if let Some(gpos) = tables.gpos
            && !self.lookups.is_empty()
        {
            // Each lookup applies in turn; inside one, the first subtable holding the pair wins.
            let mut total = 0i32;
            for &index in &self.lookups {
                let Some(lookup) = gpos.lookups.get(index) else {
                    continue;
                };
                for subtable in lookup.subtables.into_iter::<PositioningSubtable>() {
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
            for subtable in kern.subtables {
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

/// The kerning of a font file, one per distinct file for the life of the process (a font
/// reloaded with the resources is the same file).
pub(super) fn table_for(data: &[u8]) -> Option<&'static Kerning> {
    static TABLES: OnceLock<Mutex<HashMap<u64, Option<&'static Kerning>>>> = OnceLock::new();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    data.len().hash(&mut hasher);
    data.hash(&mut hasher);
    let key = hasher.finish();
    let mut tables = TABLES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()?;
    // Fonts are kept for the life of the process (a font reloaded with the resources is the
    // same file); past a bound of distinct files a font simply has no pairs.
    if !tables.contains_key(&key) && tables.len() >= MAX_FONTS {
        return None;
    }
    *tables
        .entry(key)
        .or_insert_with(|| Kerning::new(data).map(|k| &*Box::leak(Box::new(k))))
}

/// What a glyph of a `"kerning": true` provider needs to be laid out: its glyph in the font,
/// the GUI pixels one font unit is, and the step glyphs are placed on.
#[derive(Clone, Copy, Debug)]
pub struct KernRef {
    table: Option<&'static Kerning>,
    gid: u16,
    unit: f32,
    /// A GUI pixel's part one screen pixel is: the glyph's bitmap is drawn on this grid.
    pub snap: f32,
}

impl KernRef {
    pub(super) fn new(table: Option<&'static Kerning>, gid: u16, unit: f32, snap: f32) -> Self {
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
            (Some(a), Some(b)) if std::ptr::eq(a, b) => {
                f32::from(a.pair(self.gid, next.gid)) * self.unit
            }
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
