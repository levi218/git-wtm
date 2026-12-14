//! How files are spread over blocks of a disk image: cargo run --release --example spread -- <folder>
use std::collections::HashSet;
fn main() -> anyhow::Result<()> {
    let root = std::env::args().nth(1).unwrap();
    let sizes = [1u64, 2, 8, 32];
    let mut seen: Vec<HashSet<u64>> = vec![HashSet::new(); 4];
    let (mut files, mut bytes, mut bad) = (0, HashSet::new(), 0);
    let mut todo = vec![std::path::PathBuf::from(root)];
    while let Some(d) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { bad += 1; continue };
        for e in rd.flatten() {
            let t = e.file_type()?;
            if t.is_dir() { todo.push(e.path()); continue }
            if !t.is_file() { continue }
            files += 1;
            let Ok(x) = wtm_core::cow::extents(&e.path()) else { bad += 1; continue };
            for (n, lcn, _) in x {
                if lcn < 0 { continue }
                for c in lcn as u64..lcn as u64 + n {
                    bytes.insert(c);
                    for (i, mb) in sizes.iter().enumerate() { seen[i].insert(c / (mb * 256)); }
                }
            }
        }
    }
    println!("{files} files, {bad} unreadable, {:.2} GB of distinct clusters", bytes.len() as f64 / 262144.0);
    for (i, mb) in sizes.iter().enumerate() { println!("blocks of {mb} MB touched: {} = {:.2} GB", seen[i].len(), seen[i].len() as f64 * *mb as f64 / 1024.0); }
    Ok(())
}
