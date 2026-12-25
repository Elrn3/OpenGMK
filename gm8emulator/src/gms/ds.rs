//! GameMaker: Studio's data structures, where they work differently from GameMaker 8's (IWannaOpen).
//!
//! Checked against the real runner (GameMaker: Studio 1.4.1804) in a test game (gmsref/reference.txt).
//!
//! A map is a hash table of 256 buckets, and the order its keys come in (ds_map_find_first and _next, ds_map_write,
//! json_encode) is bucket by bucket, each bucket's keys oldest first. A key's bucket is the low 8 bits of the CRC-32 of
//! its bytes (a string's UTF-8, a number's 8 bytes), started at 0xFFFFFFFF and not inverted at the end. OpenGMK's maps
//! keep their keys sorted; for GameMaker: Studio games, they're kept in this order instead.

use super::vm::{error, Var};
use crate::{
    game::Game,
    gml::{self, ds, Context, Value},
};

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

const CRC_TABLE: [u32; 256] = crc_table();

fn crc32(bytes: &[u8]) -> u32 {
    bytes.iter().fold(!0u32, |c, &b| CRC_TABLE[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8))
}

/// The bucket a key goes in
fn bucket(key: &Value) -> u8 {
    (match key {
        Value::Real(r) => crc32(&r.into_inner().to_le_bytes()),
        Value::Str(s) => crc32(s.as_ref()),
    }) as u8
}

/// Whether two keys are the same: numbers have to be the same to the last bit, as their bytes are what's hashed
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Real(x), Value::Real(y)) => x.into_inner().to_bits() == y.into_inner().to_bits(),
        (Value::Str(x), Value::Str(y)) => x.as_ref() == y.as_ref(),
        _ => false,
    }
}

/// Where a key is in a map
pub fn map_find(map: &ds::Map, key: &Value) -> Option<usize> {
    let b = bucket(key);
    let start = map.keys.partition_point(|k| bucket(k) < b);
    map.keys[start..].iter().take_while(|k| bucket(k) == b).position(|k| same(k, key)).map(|i| start + i)
}

/// Puts a key in a map, after the keys of its bucket. A key that's there already gets the new value if `replace`.
/// Says whether the key was new.
pub fn map_set(map: &mut ds::Map, key: Value, value: Value, replace: bool) -> bool {
    match map_find(map, &key) {
        Some(i) => {
            if replace {
                map.values[i] = value;
            }
            false
        },
        None => {
            let b = bucket(&key);
            let at = map.keys.partition_point(|k| bucket(k) <= b);
            map.keys.insert(at, key);
            map.values.insert(at, value);
            true
        },
    }
}

// Marked values.
//
// A value in a map or a list can be marked as a ds_list or a ds_map: by ds_map_add_list and _add_map,
// ds_map_replace_list and _replace_map, ds_list_mark_as_list and _as_map, and json_decode for what's inside the JSON.
// json_encode writes the list or map a marked value names inside the JSON, and ds_map_destroy and ds_list_destroy
// destroy it with the map or list. The real runner keeps the mark on the value itself: ds_map_write and ds_list_write
// write it in the value's kind (0x40000000 for a list) and leave the value out (gmsref/reference.txt). This player keeps
// the marks apart from the values, in the runner's state.
//
// A list or a map can hold undefined too, which OpenGMK's values can't be: this player keeps a 0 there, marked as
// undefined.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    List,
    Map,
    Undefined,
}

impl Mark {
    /// What ds_map_write and ds_list_write add to a marked value's kind
    fn kind_bits(self) -> u32 {
        match self {
            Mark::List => 0x4000_0000,
            Mark::Map => 0x8000_0000,
            _ => 0,
        }
    }

    /// Whether the value names a list or a map that goes with the one it's in
    fn names_one(self) -> bool {
        matches!(self, Mark::List | Mark::Map)
    }

    /// The mark a value put in a list or a map gets: undefined, or none
    pub fn of(value: &Var) -> Mark {
        if matches!(value, Var::Undefined) { Mark::Undefined } else { Mark::None }
    }
}

fn state_ref(game: &Game) -> Option<&super::kernel::State> {
    game.gms.as_ref().map(|runner| &runner.state)
}

/// What a map's key is marked as
pub fn map_mark(game: &Game, id: i32, key: &Value) -> Mark {
    state_ref(game)
        .and_then(|s| s.map_marks.get(&id))
        .and_then(|marks| marks.iter().find(|(k, _)| same(k, key)))
        .map_or(Mark::None, |&(_, mark)| mark)
}

pub fn set_map_mark(game: &mut Game, id: i32, key: &Value, mark: Mark) {
    let state = match state(game) {
        Some(state) => state,
        None => return,
    };
    if mark == Mark::None && !state.map_marks.contains_key(&id) {
        return
    }
    let marks = state.map_marks.entry(id).or_default();
    marks.retain(|(k, _)| !same(k, key));
    if mark != Mark::None {
        marks.push((key.clone(), mark));
    }
    if marks.is_empty() {
        state.map_marks.remove(&id);
    }
}

fn forget_map_marks(game: &mut Game, id: i32) {
    if let Some(state) = state(game) {
        state.map_marks.remove(&id);
    }
}

/// A list's marks, one for each of its values, if it has any marked
fn list_marks_mut(game: &mut Game, id: i32) -> Option<&mut Vec<Mark>> {
    let len = game.lists.get(id).map_or(0, |list| list.len());
    let marks = state(game)?.list_marks.get_mut(&id)?;
    marks.resize(len, Mark::None);
    Some(marks)
}

/// What a list's value is marked as
pub fn list_mark(game: &Game, id: i32, index: usize) -> Mark {
    state_ref(game).and_then(|s| s.list_marks.get(&id)).and_then(|marks| marks.get(index)).copied().unwrap_or_default()
}

pub fn set_list_mark(game: &mut Game, id: i32, index: usize, mark: Mark) {
    let len = game.lists.get(id).map_or(0, |list| list.len());
    let state = match state(game) {
        Some(state) => state,
        None => return,
    };
    if index >= len || (mark == Mark::None && !state.list_marks.contains_key(&id)) {
        return
    }
    let marks = state.list_marks.entry(id).or_default();
    marks.resize(len, Mark::None);
    marks[index] = mark;
    if marks.iter().all(|&m| m == Mark::None) {
        state.list_marks.remove(&id);
    }
}

fn forget_list_marks(game: &mut Game, id: i32) {
    if let Some(state) = state(game) {
        state.list_marks.remove(&id);
    }
}

/// The lists and maps a map's marked values name
fn map_children(game: &Game, id: i32) -> Vec<(Mark, i32)> {
    let (marks, map) = match (state_ref(game).and_then(|s| s.map_marks.get(&id)), game.maps.get(id)) {
        (Some(marks), Some(map)) => (marks, map),
        _ => return Vec::new(),
    };
    marks
        .iter()
        .filter(|(_, mark)| mark.names_one())
        .filter_map(|(key, mark)| map_find(map, key).map(|i| (*mark, map.values[i].round())))
        .collect()
}

/// The lists and maps a list's marked values name
fn list_children(game: &Game, id: i32) -> Vec<(Mark, i32)> {
    let (marks, list) = match (state_ref(game).and_then(|s| s.list_marks.get(&id)), game.lists.get(id)) {
        (Some(marks), Some(list)) => (marks, list),
        _ => return Vec::new(),
    };
    marks.iter().zip(list).filter(|(mark, _)| mark.names_one()).map(|(&mark, value)| (mark, value.round())).collect()
}

/// Destroys a map or a list, and the lists and maps its marked values name, and theirs
fn destroy(game: &mut Game, context: &mut Context, mark: Mark, id: i32, seen: &mut Vec<(Mark, i32)>) -> gml::Result<()> {
    if seen.contains(&(mark, id)) {
        return Ok(())
    }
    seen.push((mark, id));
    let (children, function) = match mark {
        Mark::Map if game.maps.get(id).is_some() => (map_children(game, id), "ds_map_destroy"),
        Mark::List if game.lists.get(id).is_some() => (list_children(game, id), "ds_list_destroy"),
        _ => return Ok(()),
    };
    for (child_mark, child) in children {
        destroy(game, context, child_mark, child, seen)?;
    }
    match mark {
        Mark::Map => {
            forget_map_marks(game, id);
            set_legacy_map(game, id, false);
        },
        _ => {
            forget_list_marks(game, id);
            set_legacy_list(game, id, false);
        },
    }
    super::kernel::opengmk(game, context, function, &[Var::Real(f64::from(id))])?;
    Ok(())
}

/// A map as json_encode writes it: `{ "key": 1.500000, "name": "x" }`, the keys in the map's order (see above) and
/// numbers as C's "%f" writes them. A marked value's list or map is written inside, a list as `[ 1.000000, "two" ]`
/// (gmsref/reference.txt).
pub fn json_map(game: &Game, id: i32, out: &mut Vec<u8>, path: &mut Vec<(Mark, i32)>) {
    let map = match game.maps.get(id) {
        Some(map) => map,
        None => return out.extend(b"{ }"),
    };
    path.push((Mark::Map, id));
    out.extend(b"{ ");
    for (i, (key, value)) in map.keys.iter().zip(&map.values).enumerate() {
        if i > 0 {
            out.extend(b", ");
        }
        match key {
            Value::Str(s) => super::formats::json_string(out, s.as_ref()),
            Value::Real(r) => super::formats::json_string(out, format!("{:.6}", r.into_inner()).as_bytes()),
        }
        out.extend(b": ");
        json_value(game, value, map_mark(game, id, key), out, path);
    }
    out.extend(if map.keys.is_empty() { &b"}"[..] } else { &b" }"[..] });
    path.pop();
}

fn json_list(game: &Game, id: i32, out: &mut Vec<u8>, path: &mut Vec<(Mark, i32)>) {
    let list = match game.lists.get(id) {
        Some(list) => list,
        None => return out.extend(b"[ ]"),
    };
    path.push((Mark::List, id));
    out.extend(b"[ ");
    for (i, value) in list.iter().enumerate() {
        if i > 0 {
            out.extend(b", ");
        }
        json_value(game, value, list_mark(game, id, i), out, path);
    }
    out.extend(if list.is_empty() { &b"]"[..] } else { &b" ]"[..] });
    path.pop();
}

fn json_value(game: &Game, value: &Value, mark: Mark, out: &mut Vec<u8>, path: &mut Vec<(Mark, i32)>) {
    match (value, mark) {
        (_, Mark::Undefined) => out.extend(b"null"),
        (Value::Real(_), Mark::List | Mark::Map) if !path.contains(&(mark, value.round())) => {
            let id = value.round();
            if mark == Mark::List { json_list(game, id, out, path) } else { json_map(game, id, out, path) }
        },
        (Value::Str(s), _) => super::formats::json_string(out, s.as_ref()),
        (Value::Real(r), _) => out.extend(format!("{:.6}", r.into_inner()).as_bytes()),
    }
}

// Saves this player wrote before its formats matched the real runner's.
//
// Games keep the MD5 of a map's ds_map_write or json_encode text in their saves, and check it when they load them
// (Crimson Needle 3, Heavenly Host, Morning Dew). This player used to write maps in GM8's form (ds_map_write) and as
// compact JSON with the keys sorted (json_encode), so a map read from those old forms is written in them again, and
// the saves made then still load. Nothing the real runner writes is in those forms.

fn state(game: &mut Game) -> Option<&mut super::kernel::State> {
    game.gms.as_mut().map(|runner| &mut runner.state)
}

/// Whether a map came from this player's old forms
pub fn legacy_map(game: &mut Game, id: i32) -> bool {
    state(game).map_or(false, |s| s.legacy_maps.contains(&id))
}

pub fn set_legacy_map(game: &mut Game, id: i32, legacy: bool) {
    if let Some(s) = state(game) {
        if legacy { s.legacy_maps.insert(id) } else { s.legacy_maps.remove(&id) };
    }
}

fn legacy_list(game: &mut Game, id: i32) -> bool {
    state(game).map_or(false, |s| s.legacy_lists.contains(&id))
}

fn set_legacy_list(game: &mut Game, id: i32, legacy: bool) {
    if let Some(s) = state(game) {
        if legacy { s.legacy_lists.insert(id) } else { s.legacy_lists.remove(&id) };
    }
}

/// The keys and values in the order this player's maps used to keep them: numbers first, then strings by their bytes
fn sorted_pairs(map: &ds::Map) -> Vec<(&Value, &Value)> {
    let mut pairs: Vec<_> = map.keys.iter().zip(&map.values).collect();
    pairs.sort_by(|a, b| ds::cmp(a.0, b.0, 0.0.into()));
    pairs
}

/// The compact JSON this player's json_encode used to write
pub fn legacy_json(map: &ds::Map) -> Vec<u8> {
    use super::formats::{json_number, json_string};
    let mut out = vec![b'{'];
    for (i, (key, value)) in sorted_pairs(map).into_iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        match key {
            Value::Str(s) => json_string(&mut out, s.as_ref()),
            Value::Real(r) => {
                let mut number = Vec::new();
                json_number(&mut number, r.into_inner());
                json_string(&mut out, &number);
            },
        }
        out.push(b':');
        match value {
            Value::Str(s) => json_string(&mut out, s.as_ref()),
            Value::Real(r) => json_number(&mut out, r.into_inner()),
        }
    }
    out.push(b'}');
    out
}

fn ds_map_create(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let map = super::kernel::opengmk(game, context, "ds_map_create", &args)?;
    set_legacy_map(game, map.real()? as i32, false);
    Ok(map)
}

/// Destroys the map, and the lists and maps its marked values name
fn ds_map_destroy(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    if game.maps.get(id).is_none() {
        return super::kernel::opengmk(game, context, "ds_map_destroy", &args)
    }
    destroy(game, context, Mark::Map, id, &mut Vec::new())?;
    Ok(Var::Real(0.0))
}

/// Empties the map, destroying the lists and maps its marked values name, as ds_map_destroy does
/// (gmsref/reference.txt). ds_map_delete and ds_map_replace leave them.
fn ds_map_clear(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let mut seen = vec![(Mark::Map, id)];
    for (mark, child) in map_children(game, id) {
        destroy(game, context, mark, child, &mut seen)?;
    }
    forget_map_marks(game, id);
    super::kernel::opengmk(game, context, "ds_map_clear", &args)
}

fn ds_map_copy(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (id, source) = (id(&args)?, args.get(1).map_or(Ok(-1.0), Var::real)? as i32);
    let legacy = legacy_map(game, source);
    let result = super::kernel::opengmk(game, context, "ds_map_copy", &args)?;
    set_legacy_map(game, id, legacy);
    if let Some(state) = state(game) {
        match state.map_marks.get(&source).cloned() {
            Some(marks) => state.map_marks.insert(id, marks),
            None => state.map_marks.remove(&id),
        };
    }
    Ok(result)
}

fn ds_list_create(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let list = super::kernel::opengmk(game, context, "ds_list_create", &args)?;
    set_legacy_list(game, list.real()? as i32, false);
    Ok(list)
}

/// Destroys the list, and the lists and maps its marked values name
fn ds_list_destroy(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    if game.lists.get(id).is_none() {
        return super::kernel::opengmk(game, context, "ds_list_destroy", &args)
    }
    destroy(game, context, Mark::List, id, &mut Vec::new())?;
    Ok(Var::Real(0.0))
}

fn ds_list_copy(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (id, source) = (id(&args)?, args.get(1).map_or(Ok(-1.0), Var::real)? as i32);
    let legacy = legacy_list(game, source);
    let result = super::kernel::opengmk(game, context, "ds_list_copy", &args)?;
    set_legacy_list(game, id, legacy);
    if let Some(state) = state(game) {
        match state.list_marks.get(&source).cloned() {
            Some(marks) => state.list_marks.insert(id, marks),
            None => state.list_marks.remove(&id),
        };
    }
    Ok(result)
}

fn list<'a>(game: &'a mut Game, id: i32) -> gml::Result<&'a mut Vec<Value>> {
    game.lists.get_mut(id).ok_or_else(|| error(format!("ds_list {} doesn't exist", id)))
}

/// (list, value, value...): adds the values at the end
fn ds_list_add(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let values: Vec<Value> = args.iter().skip(1).map(Var::to_value).collect();
    let list = list(game, id)?;
    let start = list.len();
    list.extend(values);
    for (i, value) in args.iter().skip(1).enumerate() {
        if Mark::of(value) != Mark::None {
            set_list_mark(game, id, start + i, Mark::of(value));
        }
    }
    Ok(Var::Real(0.0))
}

/// The value at an index, or undefined if the list has no value there
fn ds_list_find_value(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let index = list_index(game, &args, 0)?;
    let list = game.lists.get(id).ok_or_else(|| error(format!("ds_list {} doesn't exist", id)))?;
    Ok(match index {
        Some(i) if list_mark(game, id, i) != Mark::Undefined => Var::from_value(&list[i]),
        _ => Var::Undefined,
    })
}

/// The index a value is to go at or come from, if the list has one there (`len` more for one that goes at the end)
fn list_index(game: &Game, args: &[Var], len: usize) -> gml::Result<Option<usize>> {
    let index = args.get(1).map_or(Ok(-1.0), Var::real)?.trunc() as i64;
    let size = game.lists.get(id(args)?).map_or(0, |list| list.len());
    Ok(usize::try_from(index).ok().filter(|&i| i < size + len))
}

fn ds_list_insert(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let index = list_index(game, &args, 1)?;
    if let Some(index) = index {
        if let Some(marks) = list_marks_mut(game, id(&args)?) {
            marks.insert(index, Mark::None);
        }
    }
    let result = super::kernel::opengmk(game, context, "ds_list_insert", &args)?;
    if let (Some(index), Some(value)) = (index, args.get(2)) {
        set_list_mark(game, id(&args)?, index, Mark::of(value));
    }
    Ok(result)
}

fn ds_list_delete(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    if let Some(index) = list_index(game, &args, 0)? {
        if let Some(marks) = list_marks_mut(game, id(&args)?) {
            marks.remove(index);
        }
    }
    super::kernel::opengmk(game, context, "ds_list_delete", &args)
}

fn ds_list_replace(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let index = list_index(game, &args, 0)?;
    let result = super::kernel::opengmk(game, context, "ds_list_replace", &args)?;
    if let Some(index) = index {
        set_list_mark(game, id(&args)?, index, args.get(2).map_or(Mark::None, Mark::of));
    }
    Ok(result)
}

/// (list, position, value): gives the position the value. The code `list[| position] = value` calls it (and the
/// accessor's other forms ds_list_set_pre and ds_list_set_post). Past the end, the list is made longer, with 0 in the
/// positions between.
fn ds_list_set(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let index = args.get(1).map_or(Ok(-1.0), Var::real)?.trunc() as i64;
    let size = game.lists.get(id).map_or(0, |list| list.len()) as i64;
    if index < 0 {
        return Ok(Var::Real(0.0))
    }
    let list = args.first().cloned().unwrap_or(Var::Real(-1.0));
    for _ in size..index {
        ds_list_add(game, context, vec![list.clone(), Var::Real(0.0)])?;
    }
    if index < size {
        ds_list_replace(game, context, args)?;
    } else {
        ds_list_add(game, context, vec![list, args.get(2).cloned().unwrap_or(Var::Real(0.0))])?;
    }
    Ok(Var::Real(0.0))
}

/// The code `grid[# x, y] = value`'s other forms
fn ds_grid_set(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    super::kernel::opengmk(game, context, "ds_grid_set", &args)
}

/// Empties the list, destroying the lists and maps its marked values name, as ds_map_clear does
fn ds_list_clear(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let mut seen = vec![(Mark::List, id)];
    for (mark, child) in list_children(game, id) {
        destroy(game, context, mark, child, &mut seen)?;
    }
    forget_list_marks(game, id);
    super::kernel::opengmk(game, context, "ds_list_clear", &args)
}

/// Sorts the list as OpenGMK does, and its values' marks with them
fn ds_list_sort(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let marks = match list_marks_mut(game, id) {
        Some(marks) => std::mem::take(marks),
        None => return super::kernel::opengmk(game, context, "ds_list_sort", &args),
    };
    let ascending = args.get(1).map_or(Ok(0.0), Var::real)? >= 0.5;
    let precision = game.ds_precision;
    let values = std::mem::take(list(game, id)?);
    let mut pairs: Vec<(Value, Mark)> = values.into_iter().zip(marks).collect();
    if ascending {
        pairs.sort_by(|x, y| ds::cmp(&x.0, &y.0, precision));
    } else {
        pairs.sort_by(|x, y| ds::cmp(&y.0, &x.0, precision));
    }
    let (values, marks): (Vec<Value>, Vec<Mark>) = pairs.into_iter().unzip();
    *list(game, id)? = values;
    if let Some(state) = state(game) {
        state.list_marks.insert(id, marks);
    }
    Ok(Var::Real(0.0))
}

/// ds_list_shuffle swaps two of the list's values: their marks go with them
pub fn swap_list_marks(game: &mut Game, id: i32, a: usize, b: usize) {
    if let Some(marks) = list_marks_mut(game, id) {
        marks.swap(a, b);
    }
}

fn ds_list_mark(game: &mut Game, args: &[Var], mark: Mark) -> gml::Result<Var> {
    if let Some(index) = list_index(game, args, 0)? {
        set_list_mark(game, id(args)?, index, mark);
    }
    Ok(Var::Real(0.0))
}

fn ds_list_mark_as_list(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    ds_list_mark(game, &args, Mark::List)
}

fn ds_list_mark_as_map(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    ds_list_mark(game, &args, Mark::Map)
}

fn id(args: &[Var]) -> gml::Result<i32> {
    Ok(args.first().map_or(Ok(-1.0), Var::real)? as i32)
}

fn value(args: &[Var], i: usize) -> Value {
    args.get(i).map(Var::to_value).unwrap_or_default()
}

fn map<'a>(game: &'a Game, args: &[Var]) -> gml::Result<&'a ds::Map> {
    let id = id(args)?;
    game.maps.get(id).ok_or_else(|| error(format!("ds_map {} doesn't exist", id)))
}

fn map_mut<'a>(game: &'a mut Game, args: &[Var]) -> gml::Result<&'a mut ds::Map> {
    let id = id(args)?;
    game.maps.get_mut(id).ok_or_else(|| error(format!("ds_map {} doesn't exist", id)))
}

/// The mark a value put in a map with ds_map_add or ds_map_replace gets (see `Mark::of`), or with one of the others
fn value_mark(args: &[Var], mark: Mark) -> Mark {
    match mark {
        Mark::None => args.get(2).map_or(Mark::None, Mark::of),
        _ => mark,
    }
}

/// Adds a key that isn't there yet, marked as `mark`, and says whether it did. A key that's there keeps its value.
fn map_add(game: &mut Game, args: &[Var], mark: Mark) -> gml::Result<Var> {
    let (key, value) = (value(args, 1), value(args, 2));
    let added = map_set(map_mut(game, args)?, key.clone(), value, false);
    if added {
        set_map_mark(game, id(args)?, &key, value_mark(args, mark));
    }
    Ok(Var::from(added))
}

/// Gives a key a new value, marked as `mark`, adding the key if it isn't there
fn map_replace(game: &mut Game, args: &[Var], mark: Mark) -> gml::Result<Var> {
    let (key, value) = (value(args, 1), value(args, 2));
    map_set(map_mut(game, args)?, key.clone(), value, true);
    set_map_mark(game, id(args)?, &key, value_mark(args, mark));
    Ok(Var::Real(0.0))
}

fn ds_map_add(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    map_add(game, &args, Mark::None)
}

fn ds_map_add_list(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    map_add(game, &args, Mark::List)
}

fn ds_map_add_map(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    map_add(game, &args, Mark::Map)
}

/// (map, key, value): adds the key, or gives it the new value if it's there. The code `map[? key] = value` calls
/// it, and `map[? key] += value` ds_map_set_post (ds_map_set_pre is the accessor's other form). ds_map_replace does the
/// same.
fn ds_map_set(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    map_replace(game, &args, Mark::None)
}

fn ds_map_replace_list(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    map_replace(game, &args, Mark::List)
}

fn ds_map_replace_map(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    map_replace(game, &args, Mark::Map)
}

fn ds_map_delete(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let key = value(&args, 1);
    let map = map_mut(game, &args)?;
    if let Some(i) = map_find(map, &key) {
        map.keys.remove(i);
        map.values.remove(i);
    }
    set_map_mark(game, id(&args)?, &key, Mark::None);
    Ok(Var::Real(0.0))
}

fn ds_map_exists(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::from(map_find(map(game, &args)?, &value(&args, 1)).is_some()))
}

/// A key's value, or undefined if it isn't there
fn ds_map_find_value(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let key = value(&args, 1);
    let map = map(game, &args)?;
    Ok(match map_find(map, &key) {
        Some(i) if map_mark(game, id(&args)?, &key) != Mark::Undefined => Var::from_value(&map.values[i]),
        _ => Var::Undefined,
    })
}

fn ds_map_find_first(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(map(game, &args)?.keys.first().map_or(Var::Undefined, Var::from_value))
}

fn ds_map_find_last(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(map(game, &args)?.keys.last().map_or(Var::Undefined, Var::from_value))
}

/// The key after one, or undefined after the last (or if the key isn't there)
fn ds_map_find_next(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let map = map(game, &args)?;
    let next = map_find(map, &value(&args, 1)).and_then(|i| map.keys.get(i + 1));
    Ok(next.map_or(Var::Undefined, Var::from_value))
}

fn ds_map_find_previous(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let map = map(game, &args)?;
    let previous = map_find(map, &value(&args, 1)).and_then(|i| i.checked_sub(1)).map(|i| &map.keys[i]);
    Ok(previous.map_or(Var::Undefined, Var::from_value))
}

/// A value as ds_map_write and ds_list_write write it: its kind (0 a number, 1 a string), then the number's 8 bytes,
/// or the string's length and bytes. GM8 wrote both every time. A marked value's kind has its mark's bits in it, and
/// the value is left out (see above), as it is for undefined (kind 5).
fn write_value(out: &mut Vec<u8>, value: &Value, mark: Mark) {
    match mark {
        Mark::None => (),
        Mark::Undefined => return out.extend(5u32.to_le_bytes()),
        Mark::List | Mark::Map => {
            let kind: u32 = if matches!(value, Value::Str(_)) { 1 } else { 0 };
            return out.extend((kind | mark.kind_bits()).to_le_bytes())
        },
    }
    match value {
        Value::Real(r) => {
            out.extend(0u32.to_le_bytes());
            out.extend(r.into_inner().to_le_bytes());
        },
        Value::Str(s) => {
            out.extend(1u32.to_le_bytes());
            out.extend((s.as_ref().len() as u32).to_le_bytes());
            out.extend(s.as_ref());
        },
    }
}

fn read_u32(data: &mut &[u8]) -> Option<u32> {
    let (bytes, rest) = (data.get(..4)?, data.get(4..)?);
    *data = rest;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// A value `write_value` wrote. A kind but 0 and 1 has nothing after it, and reads as undefined, even a marked list or
/// map: the real runner reads back a list's marked list as undefined (gmsref/reference.txt).
fn read_marked_value(data: &mut &[u8]) -> Option<(Value, Mark)> {
    match read_u32(data)? {
        0 => {
            let (bytes, rest) = (data.get(..8)?, data.get(8..)?);
            *data = rest;
            Some((Value::Real(f64::from_le_bytes(bytes.try_into().ok()?).into()), Mark::None))
        },
        1 => {
            let len = read_u32(data)? as usize;
            let (bytes, rest) = (data.get(..len)?, data.get(len..)?);
            *data = rest;
            Some((Value::Str(bytes.to_vec().into()), Mark::None))
        },
        _ => Some((Value::Real(0.0.into()), Mark::Undefined)),
    }
}

/// A value `write_value` wrote, in a structure that doesn't keep undefined: that reads as 0
fn read_value(data: &mut &[u8]) -> Option<Value> {
    read_marked_value(data).map(|(value, _)| value)
}

/// A GM8 value: its kind, a number, and a string
fn read_gm8_value(data: &mut &[u8]) -> Option<Value> {
    Value::from_reader(data)
}

fn hex_arg(args: &[Var]) -> Option<Vec<u8>> {
    match args.get(1) {
        Some(Var::Str(s)) => hex::decode(s.as_ref()).ok(),
        _ => None,
    }
}

/// The map as hex: 0x192, the number of keys, then each key and its value
fn ds_map_write(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let legacy = legacy_map(game, id(&args)?);
    let map = map(game, &args)?;
    if legacy {
        // GM8's form, as this player used to write it (see legacy_map)
        let pairs = sorted_pairs(map);
        let mut out = String::from("91010000");
        out.push_str(&hex::encode_upper((pairs.len() as u32).to_le_bytes()));
        out.extend(pairs.iter().map(|(k, _)| hex::encode_upper(k.as_bytes())));
        out.extend(pairs.iter().map(|(_, v)| hex::encode_upper(v.as_bytes())));
        return Ok(Var::from(out.as_str()))
    }
    let mut out = Vec::new();
    out.extend(0x192u32.to_le_bytes());
    out.extend((map.keys.len() as u32).to_le_bytes());
    let id = id(&args)?;
    for (key, value) in map.keys.iter().zip(&map.values) {
        write_value(&mut out, key, Mark::None);
        write_value(&mut out, value, map_mark(game, id, key));
    }
    Ok(Var::from(hex::encode_upper(out).as_str()))
}

/// Reads a map ds_map_write wrote, or GM8's (0x191: the keys, then the values), in place of what the map held
fn ds_map_read(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let pairs = hex_arg(&args).and_then(|data| {
        let mut data = data.as_slice();
        let version = read_u32(&mut data)?;
        let count = read_u32(&mut data)? as usize;
        match version {
            0x191 => {
                let keys = (0..count).map(|_| read_gm8_value(&mut data)).collect::<Option<Vec<_>>>()?;
                let values = (0..count).map(|_| read_gm8_value(&mut data)).collect::<Option<Vec<_>>>()?;
                Some((keys.into_iter().zip(values.into_iter().map(|v| (v, Mark::None))).collect::<Vec<_>>(), true))
            },
            0x192 => {
                let pairs: Option<Vec<_>> =
                    (0..count).map(|_| Some((read_value(&mut data)?, read_marked_value(&mut data)?))).collect();
                Some((pairs?, false))
            },
            _ => None,
        }
    });
    let id = id(&args)?;
    let map = map_mut(game, &args)?;
    if let Some((pairs, legacy)) = pairs {
        map.keys.clear();
        map.values.clear();
        let mut undefined = Vec::new();
        for (key, (value, mark)) in pairs {
            if map_set(map, key.clone(), value, false) && mark == Mark::Undefined {
                undefined.push(key);
            }
        }
        set_legacy_map(game, id, legacy);
        forget_map_marks(game, id);
        for key in undefined {
            set_map_mark(game, id, &key, Mark::Undefined);
        }
    }
    Ok(Var::Real(0.0))
}

/// The list as hex: 0x12E, the number of values, then each value
fn ds_list_write(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let legacy = legacy_list(game, id);
    let list = game.lists.get(id).ok_or_else(|| error(format!("ds_list {} doesn't exist", id)))?;
    if legacy {
        let mut out = String::from("2D010000");
        out.push_str(&hex::encode_upper((list.len() as u32).to_le_bytes()));
        out.extend(list.iter().map(|v| hex::encode_upper(v.as_bytes())));
        return Ok(Var::from(out.as_str()))
    }
    let mut out = Vec::new();
    out.extend(0x12Eu32.to_le_bytes());
    out.extend((list.len() as u32).to_le_bytes());
    for (i, value) in list.iter().enumerate() {
        write_value(&mut out, value, list_mark(game, id, i));
    }
    Ok(Var::from(hex::encode_upper(out).as_str()))
}

/// Reads a list ds_list_write wrote, or GM8's (0x12D), in place of what the list held
fn ds_list_read(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let values = hex_arg(&args).and_then(|data| {
        let mut data = data.as_slice();
        let version = read_u32(&mut data)?;
        let count = read_u32(&mut data)? as usize;
        match version {
            0x12D => Some((
                (0..count).map(|_| read_gm8_value(&mut data).map(|v| (v, Mark::None))).collect::<Option<Vec<_>>>()?,
                true,
            )),
            0x12E => Some(((0..count).map(|_| read_marked_value(&mut data)).collect::<Option<Vec<_>>>()?, false)),
            _ => None,
        }
    });
    let id = id(&args)?;
    let list = game.lists.get_mut(id).ok_or_else(|| error(format!("ds_list {} doesn't exist", id)))?;
    if let Some((values, legacy)) = values {
        let (values, marks): (Vec<Value>, Vec<Mark>) = values.into_iter().unzip();
        *list = values;
        set_legacy_list(game, id, legacy);
        forget_list_marks(game, id);
        for (i, mark) in marks.into_iter().enumerate() {
            if mark != Mark::None {
                set_list_mark(game, id, i, mark);
            }
        }
    }
    Ok(Var::Real(0.0))
}

fn hex_result(out: Vec<u8>) -> gml::Result<Var> {
    Ok(Var::from(hex::encode_upper(out).as_str()))
}

fn read_values(data: &mut &[u8], count: usize) -> Option<Vec<Value>> {
    (0..count).map(|_| read_value(data)).collect()
}

/// A grid as hex: 0x25A, its width and height, then each value, column by column
fn ds_grid_write(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let grid = game.grids.get(id).ok_or_else(|| error(format!("ds_grid {} doesn't exist", id)))?;
    let mut out = Vec::new();
    for n in [0x25A, grid.width(), grid.height()] {
        out.extend((n as u32).to_le_bytes());
    }
    for value in grid.all() {
        write_value(&mut out, value, Mark::None);
    }
    hex_result(out)
}

/// Reads a grid ds_grid_write wrote, which takes the grid's size, or GM8's (0x259)
fn ds_grid_read(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let grid = hex_arg(&args).and_then(|data| {
        let mut data = data.as_slice();
        if read_u32(&mut data)? != 0x25A {
            return None
        }
        let (width, height) = (read_u32(&mut data)? as usize, read_u32(&mut data)? as usize);
        let mut grid = ds::Grid::new(width, height);
        for cell in grid.all_mut() {
            *cell = read_value(&mut data)?;
        }
        Some(grid)
    });
    match grid {
        Some(grid) => {
            let id = id(&args)?;
            *game.grids.get_mut(id).ok_or_else(|| error(format!("ds_grid {} doesn't exist", id)))? = grid;
            Ok(Var::Real(0.0))
        },
        None => super::kernel::opengmk(game, context, "ds_grid_read", &args),
    }
}

// Queues.
//
// The real runner keeps a queue's values in slots, 16 at first, and twice as many each time they're all used. A value
// goes in the slot after the last one, and comes out of the first. One that came out stays in its slot, and the slots
// it leaves at the start aren't used again: 16 values in, 10 out and 5 more in, and the queue has 32 slots, values in
// 10 to 20. A new queue's slots, and the ones it gets when it grows, hold 0. ds_queue_clear lets go of every slot,
// and makes it hold undefined. As the queue grows again, it gets those slots back, still holding undefined, before
// any new ones: 17 values in a queue of 32 slots that was cleared, and its last 15 slots hold undefined, where in a new
// queue they hold 0 (gmsref/reference.txt). ds_queue_write writes every slot. OpenGMK's queue keeps only the values still in it, so this player keeps the slots apart, for each queue that
// has had a value.

#[derive(Clone)]
pub struct QueueSlots {
    /// Every slot (None for one that holds undefined)
    pub slots: Vec<Option<Value>>,
    /// The slot of the first value still in the queue
    pub start: usize,
    /// How many slots ds_queue_clear let go of, which the queue gets back, holding undefined, as it grows again
    pub cleared: usize,
}

impl Default for QueueSlots {
    fn default() -> Self {
        Self { slots: vec![Some(Value::Real(0.0.into())); 16], start: 0, cleared: 0 }
    }
}

fn queue<'a>(game: &'a mut Game, id: i32) -> gml::Result<&'a mut ds::Queue> {
    game.queues.get_mut(id).ok_or_else(|| error(format!("ds_queue {} doesn't exist", id)))
}

/// A queue's slots, made to fit what it holds now if they don't
fn queue_slots(game: &mut Game, id: i32) -> Option<&mut QueueSlots> {
    let values: Vec<Value> = game.queues.get(id)?.iter().cloned().collect();
    let slots = state(game)?.queue_slots.entry(id).or_default();
    if slots.slots.len() < slots.start + values.len()
        || slots.slots[slots.start..slots.start + values.len()]
            .iter()
            .zip(&values)
            .any(|(a, b)| !a.as_ref().is_some_and(|a| same(a, b)))
    {
        let len = values.len().max(16).next_power_of_two();
        *slots = QueueSlots { slots: values.into_iter().map(Some).collect(), start: 0, cleared: 0 };
        slots.slots.resize(len, Some(Value::Real(0.0.into())));
    }
    Some(slots)
}

fn forget_queue_slots(game: &mut Game, id: i32) {
    if let Some(state) = state(game) {
        state.queue_slots.remove(&id);
    }
}

fn ds_queue_create(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let queue = super::kernel::opengmk(game, context, "ds_queue_create", &args)?;
    forget_queue_slots(game, queue.real()? as i32);
    Ok(queue)
}

fn ds_queue_destroy(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    forget_queue_slots(game, id(&args)?);
    super::kernel::opengmk(game, context, "ds_queue_destroy", &args)
}

/// Empties the queue, and lets go of its slots (see `QueueSlots`)
fn ds_queue_clear(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let result = super::kernel::opengmk(game, context, "ds_queue_clear", &args)?;
    if let Some(state) = state(game) {
        let slots = state.queue_slots.entry(id(&args)?).or_default();
        *slots = QueueSlots { slots: Vec::new(), start: 0, cleared: slots.slots.len().max(slots.cleared) };
    }
    Ok(result)
}

fn ds_queue_copy(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (id, source) = (id(&args)?, args.get(1).map_or(Ok(-1.0), Var::real)? as i32);
    let result = super::kernel::opengmk(game, context, "ds_queue_copy", &args)?;
    let slots = queue_slots(game, source).cloned();
    if let (Some(state), Some(slots)) = (state(game), slots) {
        state.queue_slots.insert(id, slots);
    }
    Ok(result)
}

/// (queue, value, value...): puts the values at the end
fn ds_queue_enqueue(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    for value in args.iter().skip(1).map(Var::to_value) {
        let len = queue(game, id)?.len();
        if let Some(slots) = queue_slots(game, id) {
            let end = slots.start + len;
            if end == slots.slots.len() {
                let (grown, cleared) = (if end == 0 { 16 } else { end * 2 }, slots.cleared);
                slots.slots.extend((end..grown).map(|i| (i >= cleared).then(|| Value::Real(0.0.into()))));
            }
            slots.slots[end] = Some(value.clone());
        }
        queue(game, id)?.push_back(value);
    }
    Ok(Var::Real(0.0))
}

/// The first value, which comes out of the queue, or undefined if it's empty
fn ds_queue_dequeue(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    if queue(game, id)?.is_empty() {
        return Ok(Var::Undefined)
    }
    if let Some(slots) = queue_slots(game, id) {
        slots.start += 1;
    }
    Ok(queue(game, id)?.pop_front().map_or(Var::Undefined, |value| Var::from_value(&value)))
}

/// The first value, or undefined if the queue is empty
fn ds_queue_head(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(queue(game, id(&args)?)?.front().map_or(Var::Undefined, Var::from_value))
}

/// The last value, or undefined if the queue is empty
fn ds_queue_tail(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(queue(game, id(&args)?)?.back().map_or(Var::Undefined, Var::from_value))
}

/// A queue as hex: 0xCA, where its values end and start in its slots, how many slots it has, then each slot
fn ds_queue_write(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let len = queue(game, id)?.len();
    let slots = match queue_slots(game, id) {
        Some(slots) => slots.clone(),
        None => QueueSlots::default(),
    };
    let mut out = Vec::new();
    for n in [0xCA, slots.start + len, slots.start, slots.slots.len()] {
        out.extend((n as u32).to_le_bytes());
    }
    for slot in &slots.slots {
        match slot {
            Some(value) => write_value(&mut out, value, Mark::None),
            None => write_value(&mut out, &Value::Real(0.0.into()), Mark::Undefined),
        }
    }
    hex_result(out)
}

fn ds_queue_read(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let read = hex_arg(&args).and_then(|data| {
        let mut data = data.as_slice();
        if read_u32(&mut data)? != 0xCA {
            return None
        }
        let (end, start, slots) = (read_u32(&mut data)? as usize, read_u32(&mut data)? as usize, read_u32(&mut data)?);
        let slots: Vec<Option<Value>> = (0..slots)
            .map(|_| read_marked_value(&mut data).map(|(value, mark)| (mark != Mark::Undefined).then_some(value)))
            .collect::<Option<_>>()?;
        let values = slots.get(start..end.max(start))?.iter().map(|slot| slot.clone().unwrap_or_default()).collect();
        Some((QueueSlots { slots, start, cleared: 0 }, values))
    });
    let id = id(&args)?;
    let queue = queue(game, id)?;
    if let Some((slots, values)) = read {
        *queue = values;
        if let Some(state) = state(game) {
            state.queue_slots.insert(id, slots);
        }
    }
    Ok(Var::Real(0.0))
}

/// (id, values...): pushes each value in turn
fn ds_stack_push(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let stack = game.stacks.get_mut(id).ok_or_else(|| error(format!("ds_stack {} doesn't exist", id)))?;
    stack.extend(args.iter().skip(1).map(Var::to_value));
    Ok(Var::Real(0.0))
}

/// The top value, which comes off the stack, or undefined if it's empty
fn ds_stack_pop(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let stack = game.stacks.get_mut(id).ok_or_else(|| error(format!("ds_stack {} doesn't exist", id)))?;
    Ok(stack.pop().map_or(Var::Undefined, |value| Var::from_value(&value)))
}

/// The top value, or undefined if the stack is empty
fn ds_stack_top(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let stack = game.stacks.get(id).ok_or_else(|| error(format!("ds_stack {} doesn't exist", id)))?;
    Ok(stack.last().map_or(Var::Undefined, Var::from_value))
}

/// A stack as hex: 0x66, the number of values, then each value from the bottom
fn ds_stack_write(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let stack = game.stacks.get(id).ok_or_else(|| error(format!("ds_stack {} doesn't exist", id)))?;
    let mut out = Vec::new();
    out.extend(0x66u32.to_le_bytes());
    out.extend((stack.len() as u32).to_le_bytes());
    for value in stack {
        write_value(&mut out, value, Mark::None);
    }
    hex_result(out)
}

/// Reads a stack ds_stack_write wrote, or GM8's (0x65)
fn ds_stack_read(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let values = hex_arg(&args).and_then(|data| {
        let mut data = data.as_slice();
        if read_u32(&mut data)? != 0x66 {
            return None
        }
        let count = read_u32(&mut data)? as usize;
        read_values(&mut data, count)
    });
    match values {
        Some(values) => {
            let id = id(&args)?;
            *game.stacks.get_mut(id).ok_or_else(|| error(format!("ds_stack {} doesn't exist", id)))? = values;
            Ok(Var::Real(0.0))
        },
        None => super::kernel::opengmk(game, context, "ds_stack_read", &args),
    }
}

/// A priority queue as hex: 0x1F6, the number of values, then each priority, then each value
fn ds_priority_write(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let queue = game.priority_queues.get(id).ok_or_else(|| error(format!("ds_priority {} doesn't exist", id)))?;
    let mut out = Vec::new();
    out.extend(0x1F6u32.to_le_bytes());
    out.extend((queue.values.len() as u32).to_le_bytes());
    for value in queue.priorities.iter().chain(&queue.values) {
        write_value(&mut out, value, Mark::None);
    }
    hex_result(out)
}

/// Reads a priority queue ds_priority_write wrote, or GM8's (0x1F5)
fn ds_priority_read(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let read = hex_arg(&args).and_then(|data| {
        let mut data = data.as_slice();
        if read_u32(&mut data)? != 0x1F6 {
            return None
        }
        let count = read_u32(&mut data)? as usize;
        Some((read_values(&mut data, count)?, read_values(&mut data, count)?))
    });
    match read {
        Some((priorities, values)) => {
            let id = id(&args)?;
            let queue =
                game.priority_queues.get_mut(id).ok_or_else(|| error(format!("ds_priority {} doesn't exist", id)))?;
            *queue = ds::Priority { priorities, values };
            Ok(Var::Real(0.0))
        },
        None => super::kernel::opengmk(game, context, "ds_priority_read", &args),
    }
}

/// A priority queue gives up its first value of the lowest (or highest) priority, and the last value takes its place
fn priority_delete(game: &mut Game, args: &[Var], highest: bool) -> gml::Result<Var> {
    let id = id(args)?;
    let precision = game.ds_precision;
    let queue = game.priority_queues.get_mut(id).ok_or_else(|| error(format!("ds_priority {} doesn't exist", id)))?;
    let found = if highest { queue.max_id(precision) } else { queue.min_id(precision) };
    Ok(match found {
        Some(i) => {
            queue.priorities.swap_remove(i);
            Var::from_value(&queue.values.swap_remove(i))
        },
        None => Var::Real(0.0),
    })
}

fn ds_priority_delete_min(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    priority_delete(game, &args, false)
}

fn ds_priority_delete_max(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    priority_delete(game, &args, true)
}

fn ds_priority_delete_value(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id(&args)?;
    let target = value(&args, 1);
    let precision = game.ds_precision;
    let queue = game.priority_queues.get_mut(id).ok_or_else(|| error(format!("ds_priority {} doesn't exist", id)))?;
    if let Some(i) = queue.values.iter().position(|v| ds::eq(v, &target, precision)) {
        queue.priorities.swap_remove(i);
        queue.values.swap_remove(i);
    }
    Ok(Var::Real(0.0))
}

/// The data structure function with this name, if GameMaker: Studio's works differently from OpenGMK's
pub fn find(name: &str) -> Option<super::kernel::Function> {
    Some(super::kernel::Function(match name {
        "ds_map_create" => ds_map_create,
        "ds_map_destroy" => ds_map_destroy,
        "ds_map_copy" => ds_map_copy,
        "ds_list_create" => ds_list_create,
        "ds_list_destroy" => ds_list_destroy,
        "ds_list_copy" => ds_list_copy,
        "ds_list_add" => ds_list_add,
        "ds_list_find_value" => ds_list_find_value,
        "ds_list_insert" => ds_list_insert,
        "ds_list_delete" => ds_list_delete,
        "ds_list_replace" => ds_list_replace,
        "ds_list_set" | "ds_list_set_pre" | "ds_list_set_post" => ds_list_set,
        "ds_grid_set_pre" | "ds_grid_set_post" => ds_grid_set,
        "ds_list_clear" => ds_list_clear,
        "ds_list_sort" => ds_list_sort,
        "ds_list_mark_as_list" => ds_list_mark_as_list,
        "ds_list_mark_as_map" => ds_list_mark_as_map,
        "ds_map_clear" => ds_map_clear,
        "ds_map_add" => ds_map_add,
        "ds_map_add_list" => ds_map_add_list,
        "ds_map_add_map" => ds_map_add_map,
        "ds_map_set" | "ds_map_set_pre" | "ds_map_set_post" | "ds_map_replace" => ds_map_set,
        "ds_map_replace_list" => ds_map_replace_list,
        "ds_map_replace_map" => ds_map_replace_map,
        "ds_map_delete" => ds_map_delete,
        "ds_map_exists" => ds_map_exists,
        "ds_map_find_value" => ds_map_find_value,
        "ds_map_find_first" => ds_map_find_first,
        "ds_map_find_last" => ds_map_find_last,
        "ds_map_find_next" => ds_map_find_next,
        "ds_map_find_previous" => ds_map_find_previous,
        "ds_map_write" => ds_map_write,
        "ds_map_read" => ds_map_read,
        "ds_list_write" => ds_list_write,
        "ds_list_read" => ds_list_read,
        "ds_grid_write" => ds_grid_write,
        "ds_grid_read" => ds_grid_read,
        "ds_queue_create" => ds_queue_create,
        "ds_queue_destroy" => ds_queue_destroy,
        "ds_queue_clear" => ds_queue_clear,
        "ds_queue_copy" => ds_queue_copy,
        "ds_queue_enqueue" => ds_queue_enqueue,
        "ds_queue_dequeue" => ds_queue_dequeue,
        "ds_queue_head" => ds_queue_head,
        "ds_queue_tail" => ds_queue_tail,
        "ds_queue_write" => ds_queue_write,
        "ds_queue_read" => ds_queue_read,
        "ds_stack_push" => ds_stack_push,
        "ds_stack_pop" => ds_stack_pop,
        "ds_stack_top" => ds_stack_top,
        "ds_stack_write" => ds_stack_write,
        "ds_stack_read" => ds_stack_read,
        "ds_priority_write" => ds_priority_write,
        "ds_priority_read" => ds_priority_read,
        "ds_priority_delete_min" => ds_priority_delete_min,
        "ds_priority_delete_max" => ds_priority_delete_max,
        "ds_priority_delete_value" => ds_priority_delete_value,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(keys: &[Value]) -> String {
        let mut map = ds::Map { keys: Vec::new(), values: Vec::new() };
        for key in keys {
            map_set(&mut map, key.clone(), Value::Real(0.0.into()), false);
        }
        map.keys
            .iter()
            .map(|k| match k {
                Value::Str(s) => String::from_utf8_lossy(s.as_ref()).into_owned(),
                Value::Real(r) => r.into_inner().to_string(),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Orders the real runner gave (ds2 in gmsref/reference.txt)
    #[test]
    fn maps_go_in_the_real_runners_order() {
        let letters: Vec<Value> = (b'a'..=b'z').map(|c| Value::Str(vec![c].into())).collect();
        assert_eq!(order(&letters), "l b h f n d j p z t r v x g i c m k e o a u q y w s");
        let numbers: Vec<Value> = (0..=40).map(|i| Value::Real(f64::from(i).into())).collect();
        assert_eq!(
            order(&numbers),
            "37 32 2 40 3 1 11 9 15 13 23 19 31 27 39 34 5 4 7 6 22 18 30 26 36 33 0 10 8 14 12 21 17 29 25 38 35 \
             20 16 28 24"
        );
        let names: Vec<Value> = (0..50).map(|i| Value::Str(format!("k{}", i).into_bytes().into())).collect();
        assert_eq!(
            order(&names),
            "k18 k16 k33 k37 k39 k12 k31 k14 k10 k35 k46 k48 k23 k5 k27 k29 k1 k42 k7 k9 k21 k44 k40 k3 k25 k38 k36 \
             k13 k17 k19 k32 k11 k34 k30 k15 k0 k28 k26 k43 k49 k47 k4 k22 k41 k24 k2 k20 k8 k6 k45"
        );
    }

    /// The JSON this player wrote before (saves on the Pixel 7 made with it start like this)
    #[test]
    fn old_json_is_compact_and_sorted() {
        let mut map = ds::Map { keys: Vec::new(), values: Vec::new() };
        let s = |t: &str| Value::Str(t.as_bytes().to_vec().into());
        let r = |n: f64| Value::Real(n.into());
        for (key, value) in [
            (s("save_env_item[1]"), r(0.0)),
            (s("death"), r(190.0)),
            (r(3.0), r(2.0)),
            (s("save_gravity"), r(0.4)),
            (s("save_env_item[10]"), r(0.0)),
            (s("save_room"), s("r_\"road\"")),
        ] {
            map_set(&mut map, key, value, false);
        }
        assert_eq!(
            String::from_utf8(legacy_json(&map)).unwrap(),
            r#"{"3":2,"death":190,"save_env_item[10]":0,"save_env_item[1]":0,"save_gravity":0.4,"save_room":"r_\"road\""}"#
        );
    }
}
