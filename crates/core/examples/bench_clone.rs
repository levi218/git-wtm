//! Compare clone backends on a tree: cargo run --release --example bench_clone -- <tree> <empty target dir>
use std::path::PathBuf;
use wtm_core::cow::*;
fn main() -> anyhow::Result<()> {
    let a: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    for round in 0..1 {
        for b in [Backend::DuplicateExtents, Backend::CopyFile] {
            let d = a[1].join(format!("{b:?}{round}"));
            let s = clone_tree(&a[0], &d, b, &[])?;
            let t = std::time::Instant::now();
            let u = tree_usage(&d)?;
            println!("{b:?}: {} files, {} ms; own {:.1} MB, shared {:.1} MB (measured in {} ms)", s.files, s.ms, u.exclusive as f64 / 1048576.0, u.shared as f64 / 1048576.0, t.elapsed().as_millis());
            let t = std::time::Instant::now();
            remove_tree(&d)?;
            println!("  deleted in {} ms", t.elapsed().as_millis());
        }
    }
    Ok(())
}
