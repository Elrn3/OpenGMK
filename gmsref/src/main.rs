//! Usage: gmsref DEFINITION OUTPUT_DATA_WIN [GAME_NAME]
//!
//! The game name also names the folder the real runner saves in (%LOCALAPPDATA%\GAME_NAME).

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: gmsref DEFINITION OUTPUT_DATA_WIN [GAME_NAME]");
        std::process::exit(2);
    }
    let source = std::fs::read_to_string(&args[1]).unwrap_or_else(|e| {
        eprintln!("can't read {}: {}", args[1], e);
        std::process::exit(1);
    });
    let name = args.get(3).map_or("iwannaopen_reftest", String::as_str);
    match gmsref::build::build(&source, name) {
        Ok(data) => {
            std::fs::write(&args[2], &data).unwrap_or_else(|e| {
                eprintln!("can't write {}: {}", args[2], e);
                std::process::exit(1);
            });
            println!("wrote {} ({} bytes)", args[2], data.len());
        },
        Err(e) => {
            eprintln!("{}", e);
            std::process::exit(1);
        },
    }
}
