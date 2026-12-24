//! Fonts built byte by byte: a valid one and hostile ones (counts and offsets that promise far
//! more than the file holds, overlapping records, an extension that names itself).

use super::*;
use std::time::{Duration, Instant};

fn u16s(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    // The directory is sorted by tag.
    let mut tables = tables.to_vec();
    tables.sort_by_key(|(tag, _)| **tag);
    let mut out = vec![0, 1, 0, 0];
    out.extend(u16s(&[tables.len() as u16, 0, 0, 0]));
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend(*tag);
        out.extend([0; 4]);
        out.extend((offset as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        offset += data.len();
    }
    for (_, data) in &tables {
        out.extend(data);
    }
    out
}

fn font(gpos: Option<Vec<u8>>, kern: Option<Vec<u8>>) -> Vec<u8> {
    let mut head = vec![0; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"head", head),
        (b"hhea", vec![0; 36]),
        (b"maxp", vec![0, 0, 0x50, 0, 0, 10]),
    ];
    if let Some(gpos) = gpos {
        tables.push((b"GPOS", gpos));
    }
    if let Some(kern) = kern {
        tables.push((b"kern", kern));
    }
    sfnt(&tables)
}

/// A pair adjustment subtable (format 1): `first` followed by each second glyph moves by its value.
fn pair1(first: u16, seconds: &[(u16, i16)]) -> Vec<u8> {
    let mut set = u16s(&[seconds.len() as u16]);
    for &(glyph, advance) in seconds {
        set.extend(u16s(&[glyph]));
        set.extend(advance.to_be_bytes());
    }
    // format, coverage at 12, value formats (x advance, none), one set at 18.
    let mut out = u16s(&[1, 12, 4, 0, 1, 18]);
    out.extend(u16s(&[1, 1, first]));
    out.extend(set);
    out
}

fn ext(kind: u16, inner: Vec<u8>) -> Vec<u8> {
    let mut out = u16s(&[1, kind]);
    out.extend(8u32.to_be_bytes());
    out.extend(inner);
    out
}

fn lookup(kind: u16, subtables: &[Vec<u8>]) -> Vec<u8> {
    let mut offset = 6 + 2 * subtables.len();
    let mut out = u16s(&[kind, 0, subtables.len() as u16]);
    for table in subtables {
        out.extend(u16s(&[offset as u16]));
        offset += table.len();
    }
    for table in subtables {
        out.extend(table);
    }
    out
}

/// A lookup list entry whose subtables all start at the same place: `count` offsets to `table`.
fn lookup_repeating(kind: u16, count: u16, table: &[u8]) -> Vec<u8> {
    let offset = 6 + 2 * usize::from(count);
    let mut out = u16s(&[kind, 0, count]);
    for _ in 0..count {
        out.extend(u16s(&[offset as u16]));
    }
    out.extend(table);
    out
}

fn gpos(features: &[(&[u8; 4], Vec<u16>)], lookups: &[Vec<u8>]) -> Vec<u8> {
    let mut feature_list = u16s(&[features.len() as u16]);
    let mut offset = 2 + 6 * features.len();
    let mut bodies = Vec::new();
    for (tag, indices) in features {
        feature_list.extend(*tag);
        feature_list.extend(u16s(&[offset as u16]));
        let mut body = u16s(&[0, indices.len() as u16]);
        body.extend(u16s(indices));
        offset += body.len();
        bodies.extend(body);
    }
    feature_list.extend(bodies);
    let mut lookup_list = u16s(&[lookups.len() as u16]);
    let mut offset = 2 + 2 * lookups.len();
    for lookup in lookups {
        lookup_list.extend(u16s(&[offset as u16]));
        offset += lookup.len();
    }
    for lookup in lookups {
        lookup_list.extend(lookup);
    }
    let lookups_at = 12 + feature_list.len();
    let mut out = u16s(&[1, 0, 10, 12, lookups_at as u16]);
    out.extend(u16s(&[0])); // an empty script list
    out.extend(feature_list);
    out.extend(lookup_list);
    out
}

fn valid_gpos(extension: bool) -> Vec<u8> {
    let subtable = pair1(1, &[(2, -50), (3, -20)]);
    let lookup = if extension {
        lookup(9, &[ext(2, subtable)])
    } else {
        lookup(2, &[subtable])
    };
    gpos(&[(b"kern", vec![0])], &[lookup])
}

/// The legacy table: horizontal format 0 subtables, each holding (1, 2) -> `value`.
fn kern_table(subtables: usize, value: i16) -> Vec<u8> {
    let mut out = u16s(&[0, subtables as u16]);
    for _ in 0..subtables {
        out.extend(u16s(&[0, 20, 1, 1, 0, 0, 0]));
        out.extend(u16s(&[1, 2]));
        out.extend(value.to_be_bytes());
    }
    out
}

fn load(data: &[u8]) -> Option<Arc<Kerning>> {
    Registry::new().table_for(data)
}

/// Loading and a few lookups of a hostile font must be quick: the work is bounded by the caps,
/// not by what the file claims.
fn quick<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = f();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{what} took {:?}",
        start.elapsed()
    );
    out
}

#[test]
fn a_font_with_pair_positioning_kerns_its_pairs() {
    for extension in [false, true] {
        let table = load(&font(Some(valid_gpos(extension)), None)).expect("pairs");
        assert_eq!(table.pair(1, 2), -50, "extension {extension}");
        assert_eq!(table.pair(1, 3), -20);
        assert_eq!(table.pair(2, 1), 0);
        assert_eq!(table.pair(1, 9), 0);
    }
}

#[test]
fn the_legacy_kern_table_answers_when_gpos_has_no_kerning() {
    let table = load(&font(None, Some(kern_table(1, -30)))).expect("pairs");
    assert_eq!(table.pair(1, 2), -30);
    assert_eq!(table.pair(2, 1), 0);
    // A GPOS without a `kern` feature does not hide it.
    let other = gpos(
        &[(b"liga", vec![0])],
        &[lookup(2, &[pair1(1, &[(2, -99)])])],
    );
    let table = load(&font(Some(other), Some(kern_table(1, -30)))).expect("pairs");
    assert_eq!(table.pair(1, 2), -30);
}

#[test]
fn a_font_without_pair_tables_has_no_kerning() {
    assert!(load(&font(None, None)).is_none());
    assert!(load(&[]).is_none());
    assert!(load(b"not a font at all").is_none());
}

#[test]
fn the_fonts_the_game_ships_keep_their_pairs_within_the_caps() {
    use horizon_theme::fonts::*;
    for (name, data) in [
        ("geist", GEIST_REGULAR),
        ("geist medium", GEIST_MEDIUM),
        ("pixel", PIXEL_MEDIUM),
        ("bricolage", BRICOLAGE_REGULAR),
    ] {
        let Some(table) = load(data) else {
            panic!("{name} lost its kerning to a cap");
        };
        assert!(
            !table.tables.lookups.is_empty() || table.tables.kern.is_some(),
            "{name}"
        );
    }
    let geist = load(GEIST_REGULAR).unwrap();
    let face = ttf_parser::Face::parse(GEIST_REGULAR, 0).unwrap();
    let (a, v) = (
        face.glyph_index('A').unwrap(),
        face.glyph_index('V').unwrap(),
    );
    assert!(geist.pair(a.0, v.0) < 0);
}

#[test]
fn overlapping_feature_records_cannot_blow_up_the_lookup_list() {
    // Every record points two bytes into the list, i.e. at the first record's own bytes, where
    // "lookup count" reads 0x726e: tens of thousands of indices per feature, thousands of
    // features, each valid. Walked naively that is billions of indices.
    for features in [4000u16, 60000] {
        let mut list = u16s(&[features]);
        for _ in 0..features {
            list.extend(b"kern");
            list.extend(u16s(&[2]));
        }
        let mut table = u16s(&[1, 0, 10, 12, 0]);
        table.extend(u16s(&[0]));
        let lookups_at = 12 + list.len();
        table[8..10].copy_from_slice(&(lookups_at.min(0xffff) as u16).to_be_bytes());
        table.extend(list);
        table.extend(u16s(&[1, 4, 2, 0, 0]));
        table.resize(table.len() + 70_000, 0);
        let data = font(Some(table), None);
        assert!(quick("features", || load(&data)).is_none(), "{features}");
    }
}

#[test]
fn a_feature_naming_too_many_lookups_is_refused() {
    let lookups: Vec<Vec<u8>> = (0..=MAX_LOOKUPS)
        .map(|_| lookup(2, &[pair1(1, &[(2, -50)])]))
        .collect();
    let all: Vec<u16> = (0..=MAX_LOOKUPS as u16).collect();
    let data = font(Some(gpos(&[(b"kern", all.clone())], &lookups)), None);
    assert!(load(&data).is_none());
    // The cap itself is allowed.
    let data = font(
        Some(gpos(&[(b"kern", all[..MAX_LOOKUPS].to_vec())], &lookups)),
        None,
    );
    assert!(load(&data).is_some());
    // Many features, each fine, still add up to the cap on distinct lookups.
    let many: Vec<(&[u8; 4], Vec<u16>)> = all.iter().map(|&i| (b"kern", vec![i])).collect();
    assert!(load(&font(Some(gpos(&many, &lookups)), None)).is_none());
}

#[test]
fn a_lookup_with_thousands_of_subtables_is_refused() {
    let subtable = pair1(1, &[(2, -50)]);
    for count in [u16::MAX, MAX_LOOKUP_SUBTABLES + 1] {
        let data = font(
            Some(gpos(
                &[(b"kern", vec![0])],
                &[lookup_repeating(2, count, &subtable)],
            )),
            None,
        );
        assert!(quick("subtables", || load(&data)).is_none(), "{count}");
    }
    let data = font(
        Some(gpos(
            &[(b"kern", vec![0])],
            &[lookup_repeating(2, MAX_LOOKUP_SUBTABLES, &subtable)],
        )),
        None,
    );
    assert_eq!(load(&data).expect("at the cap").pair(1, 2), -50);
}

#[test]
fn the_subtables_of_all_the_lookups_together_are_capped() {
    let subtable = pair1(1, &[(2, -50)]);
    let per = MAX_LOOKUP_SUBTABLES;
    let lookups = |n: usize| -> Vec<Vec<u8>> {
        (0..n)
            .map(|_| lookup_repeating(2, per, &subtable))
            .collect()
    };
    let at_cap = MAX_SUBTABLES / usize::from(per);
    let build = |n: usize| {
        let indices = (0..n as u16).collect();
        font(Some(gpos(&[(b"kern", indices)], &lookups(n))), None)
    };
    // Each lookup moves the pair by -50.
    assert_eq!(
        load(&build(at_cap)).expect("at the cap").pair(1, 2),
        -50 * at_cap as i16
    );
    assert!(quick("lookups", || load(&build(at_cap + 1))).is_none());
    assert!(load(&build(MAX_LOOKUPS)).is_none());
}

#[test]
fn an_extension_that_names_itself_never_reaches_the_parser() {
    // ttf-parser follows extension -> extension without a bound; offset 0 is the same bytes again.
    let cyclic = ext(9, Vec::new());
    let mut looping = cyclic.clone();
    looping[4..8].copy_from_slice(&0u32.to_be_bytes());
    for subtable in [
        looping,
        ext(9, ext(9, pair1(1, &[(2, -5)]))),
        ext(1, pair1(1, &[(2, 5)])),
    ] {
        let data = font(
            Some(gpos(&[(b"kern", vec![0])], &[lookup(9, &[subtable])])),
            None,
        );
        assert!(quick("extension", || load(&data)).is_none());
    }
    // One unusable lookup does not take the usable ones with it.
    let data = font(
        Some(gpos(
            &[(b"kern", vec![0, 1])],
            &[
                lookup(9, &[ext(9, Vec::new())]),
                lookup(2, &[pair1(1, &[(2, -50)])]),
            ],
        )),
        None,
    );
    assert_eq!(load(&data).expect("the second lookup").pair(1, 2), -50);
}

#[test]
fn class_and_pair_set_counts_larger_than_the_data_give_no_pair() {
    // Format 2 promising 65535 x 65535 classes, with nothing behind the header.
    let mut classes = u16s(&[2, 16, 4, 0, 22, 26, u16::MAX, u16::MAX]);
    classes.extend(u16s(&[1, 1, 1])); // coverage
    classes.extend(u16s(&[1, 0, 0])); // class def 1
    classes.extend(u16s(&[1, 0, 0])); // class def 2
    // Format 1 whose only pair set claims 65535 records.
    let mut set = pair1(1, &[(2, -50)]);
    set[18..20].copy_from_slice(&u16::MAX.to_be_bytes());
    // Pair set offsets pointing back into the header, and past the end.
    let mut wild = pair1(1, &[(2, -50)]);
    wild[10..12].copy_from_slice(&0u16.to_be_bytes());
    let mut beyond = pair1(1, &[(2, -50)]);
    beyond[10..12].copy_from_slice(&u16::MAX.to_be_bytes());
    for (name, subtable) in [
        ("classes", classes),
        ("set", set),
        ("wild", wild),
        ("beyond", beyond),
    ] {
        let data = font(
            Some(gpos(&[(b"kern", vec![0])], &[lookup(2, &[subtable])])),
            None,
        );
        if let Some(table) = quick(name, || load(&data)) {
            for (l, r) in [(1, 2), (2, 1), (0, 0), (u16::MAX, u16::MAX)] {
                quick(name, || table.pair(l, r));
            }
            assert_eq!(table.pair(1, 2), 0, "{name}");
        }
    }
}

#[test]
fn a_kern_table_of_many_subtables_or_a_huge_table_is_refused() {
    assert!(load(&font(None, Some(kern_table(MAX_KERN_SUBTABLES, -30)))).is_some());
    assert!(load(&font(None, Some(kern_table(MAX_KERN_SUBTABLES + 1, -30)))).is_none());
    assert!(load(&font(None, Some(kern_table(2000, -30)))).is_none());
    // A subtable count the file cannot hold.
    let mut lying = kern_table(1, -30);
    lying[2..4].copy_from_slice(&u16::MAX.to_be_bytes());
    if let Some(table) = quick("kern", || load(&font(None, Some(lying)))) {
        assert_eq!(table.pair(1, 2), -30);
    }
    // A pair table over the size cap is not read at all.
    let mut huge = valid_gpos(false);
    huge.resize(MAX_TABLE_BYTES + 1, 0);
    assert!(quick("huge", || load(&font(Some(huge), None))).is_none());
    let mut huge = kern_table(1, -30);
    huge.resize(MAX_TABLE_BYTES + 1, 0);
    assert!(load(&font(Some(valid_gpos(false)), Some(huge))).is_none());
}

#[test]
fn a_truncated_font_never_panics() {
    for extension in [false, true] {
        let gpos = valid_gpos(extension);
        for len in 0..=gpos.len() {
            let data = font(Some(gpos[..len].to_vec()), None);
            if let Some(table) = load(&data) {
                for r in 0..5 {
                    table.pair(1, r);
                }
            }
        }
    }
    let whole = font(Some(valid_gpos(false)), Some(kern_table(1, -30)));
    for len in 0..=whole.len() {
        if let Some(table) = load(&whole[..len]) {
            table.pair(1, 2);
        }
    }
    let kern = kern_table(3, -30);
    for len in 0..=kern.len() {
        if let Some(table) = load(&font(None, Some(kern[..len].to_vec()))) {
            table.pair(1, 2);
        }
    }
}

#[test]
fn flipped_bytes_never_panic_or_stall() {
    let seeds = [
        font(Some(valid_gpos(false)), None),
        font(Some(valid_gpos(true)), None),
        font(None, Some(kern_table(2, -30))),
    ];
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let registry = Registry::new();
    quick("fuzz", || {
        for round in 0..6000 {
            let mut data = seeds[round % seeds.len()].clone();
            for _ in 0..=(next() % 4) {
                let at = (next() % data.len() as u64) as usize;
                data[at] = next() as u8;
            }
            if let Some(table) = registry.table_for(&data) {
                for (l, r) in [(1, 2), (1, 3), (0, 0), (65535, 1)] {
                    table.pair(l, r);
                }
            }
        }
    });
}

#[test]
fn a_table_is_shared_while_a_font_uses_it_and_freed_after() {
    let registry = Registry::new();
    let data = font(Some(valid_gpos(false)), None);
    let first = registry.table_for(&data).unwrap();
    // A resource reload loads the same file again.
    let again = registry.table_for(&data).unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    let id = first.id();
    assert_eq!(registry.resolve(id).unwrap().pair(1, 2), -50);
    drop((first, again));
    assert!(
        registry.resolve(id).is_none(),
        "a freed table resolves to nothing"
    );
    // The next font takes the slot, and the old name does not reach it.
    let other = registry
        .table_for(&font(
            Some(gpos(
                &[(b"kern", vec![0])],
                &[lookup(2, &[pair1(1, &[(2, -7)])])],
            )),
            None,
        ))
        .unwrap();
    assert_eq!(other.id().slot, id.slot);
    assert_ne!(other.id(), id);
    assert!(registry.resolve(id).is_none());
    assert_eq!(registry.resolve(other.id()).unwrap().pair(1, 2), -7);
}

#[test]
fn reloading_many_fonts_does_not_use_the_registry_up() {
    let registry = Registry::new();
    for n in 0..500i16 {
        let subtable = pair1(1, &[(2, -n)]);
        let data = font(
            Some(gpos(&[(b"kern", vec![0])], &[lookup(2, &[subtable])])),
            None,
        );
        let table = registry.table_for(&data).expect("a slot is free again");
        assert_eq!(table.pair(1, 2), -n);
    }
    assert_eq!(registry.slots.read().unwrap().len(), 1);
}

#[test]
fn only_so_many_fonts_are_alive_at_once() {
    let registry = Registry::new();
    let make = |n: i16| {
        let subtable = pair1(1, &[(2, -n)]);
        font(
            Some(gpos(&[(b"kern", vec![0])], &[lookup(2, &[subtable])])),
            None,
        )
    };
    let alive: Vec<_> = (0..MAX_FONTS as i16)
        .map(|n| registry.table_for(&make(n)).expect("room"))
        .collect();
    assert!(registry.table_for(&make(1000)).is_none());
    // A font that is already alive is still found, and a freed slot is reusable.
    assert!(registry.table_for(&make(3)).is_some());
    drop(alive);
    assert!(registry.table_for(&make(1000)).is_some());
}
