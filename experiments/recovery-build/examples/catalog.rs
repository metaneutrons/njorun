//! Inspect an actual GitHub response through the firmware's catalog parser.
fn main() {
    let path = std::env::args().nth(1).expect("catalog JSON path");
    let bytes = std::fs::read(path).expect("read catalog");
    let releases = njorun_recovery_probe::catalog(&bytes).expect("bounded release catalog");
    for release in &releases {
        println!("{}: {}", release.tag, release.assets.len());
    }
    println!("{} signed-release candidates", releases.len());
}
