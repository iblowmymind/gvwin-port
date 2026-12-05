//! Convert a saved LaserJet job: `cargo run -p pcl2pdf --example pcl2pdf -- JOB.pcl OUT.pdf [PAPER]`
//! (PAPER: the printer's default paper, Letter, A4, Legal, A5, A3, Executive; default Letter).
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("usage: pcl2pdf JOB.pcl OUT.pdf [Letter|A4|Legal|A5|A3|Executive]");
        std::process::exit(2);
    }
    let pcl = std::fs::read(&a[0]).unwrap_or_else(|e| panic!("{}: {e}", a[0]));
    let paper = a.get(2).map(|p| pcl2pdf::paper_code(p).unwrap_or_else(|| panic!("unknown paper {p}"))).unwrap_or(pcl2pdf::PAPER_LETTER);
    std::fs::write(&a[1], pcl2pdf::convert_on(&pcl, paper)).unwrap_or_else(|e| panic!("{}: {e}", a[1]));
}
