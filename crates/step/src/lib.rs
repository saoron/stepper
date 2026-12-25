//! Fast STEP (ISO 10303-21) reader producing a [`stepper_kernel::Model`].
//!
//! Records are located and parsed into typed entities in parallel chunks,
//! then the assembly tree and per-part B-reps are built (parts in parallel).

mod build;
pub mod entities;
pub mod lexer;

use rayon::prelude::*;
use std::time::{Duration, Instant};
use stepper_kernel::Model;

#[derive(Debug, Default, Clone)]
pub struct StepTimings {
    pub parse: Duration,
    pub build: Duration,
    pub entities: usize,
}

#[derive(Debug)]
pub enum StepError {
    NotStep,
}

impl std::fmt::Display for StepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StepError::NotStep => write!(f, "not an ISO 10303-21 file (no DATA section)"),
        }
    }
}

impl std::error::Error for StepError {}

/// Quick sniff for the Part 21 magic.
pub fn is_step(buf: &[u8]) -> bool {
    let head = &buf[..buf.len().min(4096)];
    memchr::memmem::find(head, b"ISO-10303-21").is_some()
}

pub fn parse_db(buf: &[u8]) -> Result<build::Db, StepError> {
    let (start, end) = lexer::data_section(buf).ok_or(StepError::NotStep)?;
    let chunks = lexer::split_chunks(buf, start, end, rayon::current_num_threads() * 4);
    let parts: Vec<(Vec<u32>, Vec<entities::Ent>)> = chunks
        .par_iter()
        .map(|&(s, e)| {
            let cap = (e - s) / 60;
            let (mut ids, mut ents) = (Vec::with_capacity(cap), Vec::with_capacity(cap));
            lexer::scan(buf, s, e, |r| {
                let body = &buf[r.start as usize..r.end as usize];
                ids.push(r.id);
                ents.push(entities::parse_entity(body));
            });
            (ids, ents)
        })
        .collect();
    Ok(build::Db::from_chunks(parts))
}

/// Parse STEP bytes into a model (geometry not yet tessellated).
pub fn read(buf: &[u8]) -> Result<(Model, StepTimings), StepError> {
    let t0 = Instant::now();
    let db = parse_db(buf)?;
    let t1 = Instant::now();
    let model = build::build_model(&db);
    let t2 = Instant::now();
    let n = db.ents.len();
    // Dropping millions of small allocations is surprisingly slow; do it off-thread
    // (the browser build has no threads).
    #[cfg(not(target_family = "wasm"))]
    std::thread::spawn(move || drop(db));
    #[cfg(target_family = "wasm")]
    drop(db);
    Ok((
        model,
        StepTimings {
            parse: t1 - t0,
            build: t2 - t1,
            entities: n,
        },
    ))
}
