//! `rt-bench`: carga reproducible contra un servidor compatible con Sentry y grabación de corpus.
//!
//! Ejemplos:
//!   rt-bench run --base http://127.0.0.1:7289 --profile prodmix --container app=rt-glitchtip-web-1 ...
//!   rt-bench record --listen 127.0.0.1:7290 --out compat/corpus/sentry-node --source sentry-node-11.23.0

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use rt_bench::cgroup::{Reading, docker_dir, read_dir};
use rt_bench::load::{self, Req, Target};
use rt_bench::report::{sum_series, usage};
use rt_bench::rng::SplitMix64;
use rt_bench::run::{Pace, is_drained, send_all, summarize};
use serde_json::json;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Parser)]
#[command(about = "Benchmark y corpus de rabbit-tracer")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Graba cada petición recibida como caso del corpus.
    Record {
        #[arg(long)]
        listen: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        source: String,
    },
    /// Corre un perfil de carga y mide los contenedores.
    Run(RunArgs),
}

#[derive(Parser)]
struct RunArgs {
    #[arg(long)]
    base: String,
    #[arg(long, default_value_t = 1)]
    project: u64,
    #[arg(long, default_value = "0123456789abcdef0123456789abcdef")]
    key: String,
    /// small, small-x10, prodmix, burst, junk, oversized, soak, idle
    #[arg(long)]
    profile: String,
    /// Peticiones (perfiles por cantidad).
    #[arg(long)]
    count: Option<usize>,
    #[arg(long, default_value_t = 100)]
    concurrency: usize,
    /// Peticiones por segundo fijas en vez de "lo más rápido posible".
    #[arg(long)]
    rate: Option<f64>,
    /// Duración en segundos para perfiles a ritmo fijo (soak o --rate).
    #[arg(long)]
    seconds: Option<f64>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// `rol=contenedor`, por ejemplo `app=rt-glitchtip-web-1`. Roles: app, db, aux.
    #[arg(long = "container")]
    containers: Vec<String>,
    /// Nombre del sistema medido (glitchtip-6.2.6, rustrak, rabbit-tracer...).
    #[arg(long)]
    label: String,
    /// Archivo JSONL donde se añade el resultado.
    #[arg(long)]
    out: PathBuf,
    /// Segundos de reposo antes de medir.
    #[arg(long, default_value_t = 5.0)]
    settle: f64,
    /// Tope de espera a que el servidor quede ocioso.
    #[arg(long, default_value_t = 900.0)]
    drain_timeout: f64,
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn loadavg() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn build(a: &RunArgs) -> Result<(Vec<Req>, Pace)> {
    let t = Target {
        project_id: a.project,
        key: a.key.clone(),
        now: now_secs(),
    };
    let mut rng = SplitMix64::new(a.seed);
    let fixed_rate = |n: usize, rate: f64| (0..n).map(|i| i as f64 / rate).collect::<Vec<f64>>();
    let out = match a.profile.as_str() {
        "small" | "small-x10" => {
            let at = load::small_arrivals(if a.profile == "small" { 1 } else { 10 });
            let reqs = at
                .iter()
                .map(|_| load::store_request(&t, &load::store_client_event(&mut rng, 300, t.now)))
                .collect();
            (reqs, Pace::Schedule { at, max_in_flight: 32 })
        }
        "prodmix" | "soak" => {
            let (n, pace) = match (a.profile.as_str(), a.rate) {
                ("soak", _) | (_, Some(_)) => {
                    let rate = a.rate.unwrap_or(50.0);
                    let n = (rate * a.seconds.unwrap_or(7200.0)) as usize;
                    (
                        n,
                        Pace::Schedule {
                            at: fixed_rate(n, rate),
                            max_in_flight: a.concurrency,
                        },
                    )
                }
                _ => {
                    let n = a.count.unwrap_or(10_000);
                    (n, Pace::Concurrent(a.concurrency))
                }
            };
            ((0..n).map(|_| load::prodmix_request(&mut rng, &t)).collect(), pace)
        }
        "burst" => {
            // Con `--rate`, los mismos eventos a ritmo fijo durante `--seconds` (pruebas de caída de Postgres y espejo).
            let (n, pace) = match a.rate {
                Some(rate) => {
                    let n = (rate * a.seconds.unwrap_or(60.0)) as usize;
                    (
                        n,
                        Pace::Schedule {
                            at: fixed_rate(n, rate),
                            max_in_flight: a.concurrency,
                        },
                    )
                }
                None => (a.count.unwrap_or(20_000), Pace::Concurrent(a.concurrency)),
            };
            let reqs = (0..n)
                .map(|_| load::store_client_envelope_request(&t, &load::store_client_event(&mut rng, 300, t.now)))
                .collect();
            (reqs, pace)
        }
        "junk" => (
            (0..a.count.unwrap_or(5_000))
                .map(|_| load::junk_request(&mut rng, &t))
                .collect(),
            Pace::Concurrent(a.concurrency),
        ),
        // Reposo: no se manda nada; `run` espera `--seconds` midiendo.
        "idle" => (Vec::new(), Pace::Concurrent(1)),
        "oversized" => (
            (0..a.count.unwrap_or(20))
                .map(|_| load::oversized_request(&mut rng, &t))
                .collect(),
            Pace::Concurrent(4),
        ),
        other => bail!("perfil desconocido: {other}"),
    };
    Ok(out)
}

/// Marca de tiempo y una lectura por contenedor.
type Sample = (f64, Vec<Reading>);

struct Container {
    role: String,
    name: String,
    dir: PathBuf,
}

fn resolve(specs: &[String]) -> Result<Vec<Container>> {
    specs
        .iter()
        .map(|s| {
            let (role, name) = s.split_once('=').context("--container debe ser rol=nombre")?;
            let id = std::process::Command::new("docker")
                .args(["inspect", "-f", "{{.Id}}", name])
                .output()?;
            let id = String::from_utf8(id.stdout)?.trim().to_string();
            let dir = docker_dir(&id);
            read_dir(&dir).with_context(|| format!("no se puede leer el cgroup de {name} en {}", dir.display()))?;
            Ok(Container {
                role: role.into(),
                name: name.into(),
                dir,
            })
        })
        .collect()
}

async fn run(a: RunArgs) -> Result<()> {
    let containers = Arc::new(resolve(&a.containers)?);
    eprintln!("[{}] generando {} ...", a.label, a.profile);
    let (reqs, pace) = build(&a)?;
    let bytes: usize = reqs.iter().map(|r| r.body.len()).sum();
    eprintln!(
        "[{}] {} peticiones, {:.1} MiB; reposo {} s",
        a.label,
        reqs.len(),
        bytes as f64 / 1048576.0,
        a.settle
    );
    tokio::time::sleep(Duration::from_secs_f64(a.settle)).await;

    // Muestreo cada 0.5 s de todos los contenedores, en la misma marca de tiempo.
    let started = Instant::now();
    let samples: Arc<Mutex<Vec<Sample>>> = Arc::new(Mutex::new(Vec::new()));
    let sample_once = {
        let (containers, samples) = (containers.clone(), samples.clone());
        move || {
            let r: Vec<Reading> = containers
                .iter()
                .map(|c| read_dir(&c.dir).unwrap_or_default())
                .collect();
            samples
                .lock()
                .expect("muestras")
                .push((started.elapsed().as_secs_f64(), r));
        }
    };
    sample_once();
    let sampler = {
        let sample_once = sample_once.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(500));
            loop {
                tick.tick().await;
                sample_once();
            }
        })
    };
    let load_start = loadavg();
    let send_start = started.elapsed().as_secs_f64();
    let (outcomes, send_seconds) = if a.profile == "idle" {
        let secs = a.seconds.unwrap_or(60.0);
        tokio::time::sleep(Duration::from_secs_f64(secs)).await;
        (Vec::new(), secs)
    } else {
        send_all(&a.base, Arc::new(reqs), pace).await
    };
    let send_end = started.elapsed().as_secs_f64();
    eprintln!(
        "[{}] enviado en {:.1} s; esperando a que quede ocioso",
        a.label, send_seconds
    );

    // Ocioso: la CPU sumada de todos los contenedores sube menos de 50 ms por segundo durante 3 segundos.
    let mut cpu = Vec::new();
    let drained = loop {
        let total: u64 = containers
            .iter()
            .map(|c| read_dir(&c.dir).unwrap_or_default().cpu_usec)
            .sum();
        cpu.push(total);
        if is_drained(&cpu, 50_000, 3) {
            break true;
        }
        if started.elapsed().as_secs_f64() - send_end > a.drain_timeout {
            break false;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    let drain_seconds = started.elapsed().as_secs_f64() - send_end;
    sample_once();
    sampler.abort();

    let samples = samples.lock().expect("muestras").clone();
    let series = |i: usize| samples.iter().map(|(t, r)| (*t, r[i])).collect::<Vec<_>>();
    let mut per_container = serde_json::Map::new();
    for (i, c) in containers.iter().enumerate() {
        per_container.insert(
            c.name.clone(),
            json!({"role": c.role, "usage": usage(&series(i), send_start, send_end)}),
        );
    }
    let mut per_role = serde_json::Map::new();
    for role in ["app", "db", "aux"] {
        let idx: Vec<usize> = containers
            .iter()
            .enumerate()
            .filter(|(_, c)| c.role == role)
            .map(|(i, _)| i)
            .collect();
        if !idx.is_empty() {
            let summed = sum_series(&idx.iter().map(|i| series(*i)).collect::<Vec<_>>());
            per_role.insert(role.into(), json!(usage(&summed, send_start, send_end)));
        }
    }
    let all = sum_series(&(0..containers.len()).map(series).collect::<Vec<_>>());
    let total = usage(&all, send_start, send_end);
    let send = summarize(&outcomes, send_seconds);
    let per_10k = |cpu: f64| {
        if send.accepted_events > 0 {
            cpu * 10_000.0 / send.accepted_events as f64
        } else {
            0.0
        }
    };
    let app_cpu = per_role
        .get("app")
        .and_then(|u| u["cpu_seconds"].as_f64())
        .unwrap_or(0.0);
    let result = json!({
        "label": a.label, "profile": a.profile, "seed": a.seed, "concurrency": a.concurrency, "rate": a.rate,
        "unix_time": now_secs(), "loadavg_start": load_start, "loadavg_end": loadavg(),
        "send": send, "drained": drained, "drain_seconds": drain_seconds,
        "cpu_s_per_10k_events_total": per_10k(total.cpu_seconds), "cpu_s_per_10k_events_app": per_10k(app_cpu),
        "total": total, "roles": per_role, "containers": per_container,
    });
    let line = serde_json::to_string(&result)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&a.out)?
        .write_all(format!("{line}\n").as_bytes())?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Record { listen, out, source } => {
            let listener = tokio::net::TcpListener::bind(&listen).await?;
            eprintln!("grabando en {} desde http://{listen}", out.display());
            axum::serve(listener, rt_bench::record::app(out, source)).await?;
            Ok(())
        }
        Cmd::Run(a) => run(a).await,
    }
}
