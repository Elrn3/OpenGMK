//! Walks the variable and function reference chains of a data file and prints where each ends (for working out the
//! file format)

fn u32_at(raw: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(raw[at..at + 4].try_into().unwrap())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let raw = std::fs::read(&args[1]).expect("can't read the file");
    let mut chunks = std::collections::HashMap::new();
    let mut at = 8;
    while at + 8 <= raw.len() {
        let name = String::from_utf8_lossy(&raw[at..at + 4]).into_owned();
        let len = u32_at(&raw, at + 4) as usize;
        chunks.insert(name, (at + 8, len));
        at += 8 + len;
    }
    let (strg, _) = chunks["STRG"];
    let string_count = u32_at(&raw, strg) as usize;
    let string_index: std::collections::HashMap<usize, usize> =
        (0..string_count).map(|i| (u32_at(&raw, strg + 4 + i * 4) as usize + 4, i)).collect();
    let name = |ptr: usize| {
        let end = raw[ptr..].iter().position(|&b| b == 0).unwrap();
        String::from_utf8_lossy(&raw[ptr..ptr + end]).into_owned()
    };
    let walk = |first: usize, occurrences: u32| {
        let mut at = first;
        let mut last = 0;
        for _ in 0..occurrences {
            last = u32_at(&raw, at + 4);
            at += (last & 0x07FF_FFFF) as usize;
        }
        last
    };
    let (vari, vlen) = chunks["VARI"];
    let mut at = vari + 12;
    let mut shown = 0;
    while at + 20 <= vari + vlen && shown < 12 {
        let ptr = u32_at(&raw, at) as usize;
        let (inst, id, occ, first) = (u32_at(&raw, at + 4) as i32, u32_at(&raw, at + 8) as i32, u32_at(&raw, at + 12), u32_at(&raw, at + 16) as i32);
        if occ > 0 {
            let last = walk(first as usize, occ);
            println!("var {} inst {} id {} occ {} last ref {:#010x} (low {}), name string #{:?}", name(ptr), inst, id, occ, last, last & 0x07FF_FFFF, string_index.get(&ptr));
            shown += 1;
        }
        at += 20;
    }
    let (func, _) = chunks["FUNC"];
    let count = u32_at(&raw, func) as usize;
    for i in 0..count.min(6) {
        let e = func + 4 + i * 12;
        let ptr = u32_at(&raw, e) as usize;
        let (occ, first) = (u32_at(&raw, e + 4), u32_at(&raw, e + 8) as i32);
        let last = if occ > 0 { walk(first as usize, occ) } else { 0 };
        println!("func {} occ {} first {:#x} last ref {:#010x} (low {}), name string #{:?}", name(ptr), occ, first, last, last & 0x07FF_FFFF, string_index.get(&ptr));
    }
    // The code locals after the functions
    let at = func + 4 + count * 12;
    let n = u32_at(&raw, at);
    println!("code locals: {} entries; first: {} locals, code {}", n, u32_at(&raw, at + 4), name(u32_at(&raw, at + 8) as usize));
    for k in 0..u32_at(&raw, at + 4) as usize {
        println!("  local {} {}", u32_at(&raw, at + 12 + k * 8), name(u32_at(&raw, at + 16 + k * 8) as usize));
    }
}
