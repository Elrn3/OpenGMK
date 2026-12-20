//! Prints where each chunk of a data file is, or the bytes of one chunk (for working out the file format)
//!
//!     cargo run --release --example rawchunk -- path/to/data.win [CHUNK [START [LEN]]]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let raw = std::fs::read(&args[1]).expect("can't read the file");
    let mut at = 8;
    let end = 8 + u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
    while at + 8 <= end {
        let name = String::from_utf8_lossy(&raw[at..at + 4]).into_owned();
        let len = u32::from_le_bytes(raw[at + 4..at + 8].try_into().unwrap()) as usize;
        match args.get(2) {
            None => println!("{} at {:#x} len {}", name, at + 8, len),
            Some(want) if *want == name => {
                let start: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
                let count: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(len.min(256));
                let data = &raw[at + 8 + start..(at + 8 + start + count).min(at + 8 + len)];
                for (i, row) in data.chunks(16).enumerate() {
                    let hex: Vec<String> = row.iter().map(|b| format!("{:02x}", b)).collect();
                    let text: String = row.iter().map(|&b| if (32..127).contains(&b) { b as char } else { '.' }).collect();
                    println!("{:#08x} (+{:5}) {:<48} {}", at + 8 + start + i * 16, start + i * 16, hex.join(" "), text);
                }
            },
            _ => (),
        }
        at += 8 + len;
    }
}
