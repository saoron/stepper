//! Parse-phase micro benchmark: `cargo run --release -p stepper-step --example parse_bench -- file.step [N]`
use rayon::prelude::*;
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("file");
    let n: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(20);
    let file = std::fs::File::open(&path).unwrap();
    let buf = unsafe { memmap2::Mmap::map(&file) }.unwrap();
    let mut t_scan = Vec::new();
    let mut t_parse = Vec::new();
    let mut t_db = Vec::new();
    let mut t_total = Vec::new();
    for _ in 0..n {
        let t0 = Instant::now();
        let (start, end) = stepper_step::lexer::data_section(&buf).unwrap();
        let chunks = stepper_step::lexer::split_chunks(&buf, start, end, rayon::current_num_threads() * 4);
        let counts: Vec<usize> = chunks
            .par_iter()
            .map(|&(s, e)| {
                let mut k = 0;
                stepper_step::lexer::scan(&buf, s, e, |_| k += 1);
                k
            })
            .collect();
        let t1 = Instant::now();
        let parts: Vec<Vec<(u32, stepper_step::entities::Ent)>> = chunks
            .par_iter()
            .map(|&(s, e)| {
                let mut out = Vec::with_capacity((e - s) / 60);
                stepper_step::lexer::scan(&buf, s, e, |r| {
                    out.push((r.id, stepper_step::entities::parse_entity(&buf[r.start as usize..r.end as usize])));
                });
                out
            })
            .collect();
        let t2 = Instant::now();
        drop(parts);
        let t3 = Instant::now();
        let db = stepper_step::parse_db(&buf).unwrap();
        let t4 = Instant::now();
        std::thread::spawn(move || drop(db)).join().unwrap();
        t_scan.push((t1 - t0).as_secs_f64() * 1e3);
        t_parse.push((t2 - t1).as_secs_f64() * 1e3);
        t_db.push((t3 - t2).as_secs_f64() * 1e3);
        t_total.push((t4 - t3).as_secs_f64() * 1e3);
        let _ = counts;
    }
    let st = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        format!("{:.1}/{:.1}", v[0], v[v.len() / 2])
    };
    println!(
        "scan-only {}  scan+parse(par) {}  drop-parts {}  parse_db(full) {}   (min/median ms, {} ents/elem {}B)",
        st(&mut t_scan),
        st(&mut t_parse),
        st(&mut t_db),
        st(&mut t_total),
        n,
        std::mem::size_of::<stepper_step::entities::Ent>()
    );
}
