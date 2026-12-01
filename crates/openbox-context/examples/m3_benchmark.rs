use std::{env, fs::File, hint::black_box, time::Instant};

use openbox_context::{estimate_context_tokens, trim};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Cases {
    iterations: usize,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    turns: u32,
    messages: Vec<Value>,
    budget: u64,
    overhead: u64,
    archive_id: String,
    tokens: u64,
    kept: usize,
    estimate: Value,
    python_estimate: Value,
    python_trim: Value,
}

fn timing<R>(iterations: usize, mut operation: impl FnMut() -> R) -> Value {
    for _ in 0..3 {
        black_box(operation());
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        let result = black_box(operation());
        samples.push(start.elapsed().as_secs_f64() * 1e6);
        drop(result);
    }
    samples.sort_by(f64::total_cmp);
    let median = (samples[(iterations - 1) / 2] + samples[iterations / 2]) / 2.0;
    let p95 = samples[(iterations * 95).div_ceil(100) - 1];
    json!({ "median_us": median, "p95_us": p95 })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = env::args()
        .nth(1)
        .ok_or("usage: m3_benchmark <python-bench.json>")?;
    let cases: Cases = serde_json::from_reader(File::open(input)?)?;
    assert!(cases.iterations > 0);
    let mut results = Vec::new();
    for case in cases.cases {
        let estimate = || estimate_context_tokens(black_box(&case.messages)).unwrap();
        let compact = || trim(black_box(&case.messages), case.budget, case.overhead).unwrap();
        assert_eq!(json!(estimate()), case.estimate);
        let expected = compact();
        assert_eq!(expected.estimate().total_tokens, case.tokens);
        assert_eq!(expected.messages().len(), case.kept);
        assert_eq!(expected.archive().unwrap().id(), case.archive_id);
        results.push(json!({
            "turns": case.turns,
            "messages": case.messages.len(),
            "budget": case.budget,
            "kept": case.kept,
            "estimated_tokens": case.tokens,
            "python_estimate": case.python_estimate,
            "python_trim": case.python_trim,
            "rust_estimate": timing(cases.iterations, estimate),
            "rust_trim": timing(cases.iterations, compact),
        }));
    }
    println!("{}", serde_json::to_string_pretty(&results)?);
    Ok(())
}
