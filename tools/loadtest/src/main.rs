use clap::Parser;
use futures_util::StreamExt;
use serde_json::json;
use std::time::Instant;

#[derive(Parser, Debug)]
#[command(
    name = "rrouter-loadtest",
    about = "Burst & long-stream load tester for rrouter"
)]
struct Args {
    #[arg(long, default_value = "http://127.0.0.1:8080")]
    base_url: String,
    #[arg(long, default_value = "")]
    api_key: String,
    #[arg(long, default_value = "coder")]
    model: String,
    #[arg(long, default_value_t = 10)]
    concurrency: usize,
    #[arg(long, default_value_t = 50)]
    requests: usize,
    #[arg(long, default_value_t = false)]
    stream: bool,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let client = reqwest::Client::new();
    let url = format!(
        "{}/v1/chat/completions",
        args.base_url.trim_end_matches('/')
    );
    let start = Instant::now();

    let mut handles = Vec::new();
    let per_worker = (args.requests / args.concurrency.max(1)).max(1);

    for w in 0..args.concurrency.max(1) {
        let client = client.clone();
        let url = url.clone();
        let key = args.api_key.clone();
        let model = args.model.clone();
        let stream = args.stream;
        handles.push(tokio::spawn(async move {
            let mut ok = 0u64;
            let mut err = 0u64;
            let mut latencies = Vec::new();
            for i in 0..per_worker {
                let t0 = Instant::now();
                let mut req = client.post(&url).json(&json!({
                    "model": model,
                    "stream": stream,
                    "messages": [{ "role": "user", "content": format!("worker {w} ping {i}") }]
                }));
                if !key.is_empty() {
                    req = req.bearer_auth(&key);
                }
                match req.send().await {
                    Ok(resp) if resp.status().is_success() => {
                        if stream {
                            let mut s = resp.bytes_stream();
                            while let Some(chunk) = s.next().await {
                                if chunk.is_err() {
                                    err += 1;
                                    break;
                                }
                            }
                        } else {
                            let _ = resp.bytes().await;
                        }
                        ok += 1;
                        latencies.push(t0.elapsed().as_millis() as u64);
                    }
                    _ => err += 1,
                }
            }
            (ok, err, latencies)
        }));
    }

    let mut total_ok = 0u64;
    let mut total_err = 0u64;
    let mut all_lat = Vec::new();
    for h in handles {
        if let Ok((o, e, l)) = h.await {
            total_ok += o;
            total_err += e;
            all_lat.extend(l);
        }
    }
    all_lat.sort_unstable();
    let p50 = all_lat.get(all_lat.len() / 2).copied().unwrap_or(0);
    let p95 = all_lat
        .get((all_lat.len() * 95) / 100)
        .copied()
        .unwrap_or(0);
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "Done in {:.2}s | ok={} err={} | rps={:.1} | p50={}ms p95={}ms",
        elapsed,
        total_ok,
        total_err,
        (total_ok as f64) / elapsed.max(0.001),
        p50,
        p95
    );
}
