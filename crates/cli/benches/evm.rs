#![allow(missing_docs, unexpected_cfgs, clippy::missing_const_for_fn)]

use criterion::{
    BenchmarkGroup, Criterion, criterion_group, criterion_main, measurement::WallTime,
};
use evm2_cli::evm_bench::{self, BenchCase, BenchCaseKind, BenchKind};
use std::{env, time::Duration};

#[path = "evm/fixture.rs"]
mod fixture;
#[cfg(feature = "guillotine")]
#[path = "evm/guillotine.rs"]
mod guillotine;
#[cfg(feature = "guillotine")]
#[path = "evm/mainnet_guillotine.rs"]
mod mainnet_guillotine;
#[cfg(feature = "jit")]
#[path = "evm/jit.rs"]
mod jit;
#[path = "evm/mainnet.rs"]
mod mainnet;
#[path = "evm/mainnet_revm.rs"]
mod mainnet_revm;
#[path = "evm/revm.rs"]
mod revm;
#[path = "evm/support.rs"]
mod support;

const WARM_UP: Duration = Duration::from_secs(1);
const MEASUREMENT: Duration = Duration::from_secs(2);
const SAMPLE_SIZE: usize = 10;

/// Blockchain-replay cases run ~110 ms per iteration, so the default budget
/// collects 10 samples from 20 iterations -- too thin to compare two engines.
/// Replay cases therefore get their own budget, overridable through
/// `EVM2_BENCH_REPLAY_MEASUREMENT_SECS` and `EVM2_BENCH_REPLAY_SAMPLES`.
const REPLAY_WARM_UP: Duration = Duration::from_secs(3);
const REPLAY_MEASUREMENT_SECS: u64 = 15;
const REPLAY_SAMPLE_SIZE: usize = 20;

fn maybe_run_rss_probe() -> bool {
    let Ok(engine) = env::var("EVM2_BENCH_RSS_ENGINE") else {
        return false;
    };
    let case_name = env::var("EVM2_BENCH_RSS_CASE")
        .unwrap_or_else(|_| "mainnet_25347446_25347455".to_owned());
    let bench = evm_bench::BENCHES
        .iter()
        .copied()
        .find(|b| b.name == case_name)
        .unwrap_or_else(|| panic!("unknown RSS bench: {case_name}"));
    match bench.kind {
        BenchKind::BlockchainReplay => {
            let bc = BenchCase::blockchain_replay(bench.name, bench.fixture_path);
            match engine.as_str() {
                "evm2" => {
                    let p = mainnet::PreparedBench::load(&bc);
                    p.sanity_check();
                }
                "revm" => {
                    let p = mainnet_revm::PreparedBench::load(&bc);
                    p.run_revm_only();
                }
                #[cfg(feature = "guillotine")]
                "guillotine" => {
                    let p = mainnet_guillotine::PreparedBench::load(&bc);
                    p.run_guillotine_only();
                }
                other => panic!("unknown EVM2_BENCH_RSS_ENGINE={other}"),
            }
        }
        BenchKind::Transaction { spec } => {
            let suites = fixture::Suites::load(std::iter::once(bench.fixture_path));
            let bc = BenchCase::transaction(bench.name, spec, bench.fixture_path, bench.jit);
            match engine.as_str() {
                "evm2" => {
                    let p = support::PreparedBench::load(&bc, &suites);
                    p.sanity_check();
                }
                "revm" => {
                    let p = revm::PreparedBench::load(&bc, &suites);
                    p.sanity_check();
                }
                #[cfg(feature = "guillotine")]
                "guillotine" => {
                    let p = guillotine::PreparedBench::load_isolated(&bc, &suites, false);
                    p.run_once_only(false);
                }
                #[cfg(feature = "guillotine")]
                "guillotine-cold" => {
                    let p = guillotine::PreparedBench::load_isolated(&bc, &suites, false);
                    p.run_once_only(true);
                }
                other => panic!("unknown EVM2_BENCH_RSS_ENGINE={other}"),
            }
        }
        _ => panic!("unsupported RSS bench kind"),
    }
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    println!("RSS_RESULT engine={engine} case={case_name} maxrss_kb={}", ru.ru_maxrss);
    true
}

fn evm(c: &mut Criterion) {
    if maybe_run_rss_probe() {
        return;
    }
    let mut group = c.benchmark_group("evm");
    apply_default_budget(&mut group);

    let shard = env::var("EVM2_BENCH_SHARD").ok();
    assert!(
        matches!(shard.as_deref(), None | Some("interpreter" | "jit" | "jit-mainnet")),
        "unknown EVM2_BENCH_SHARD: {shard:?}"
    );
    let bench_interpreter = matches!(shard.as_deref(), None | Some("interpreter"));
    assert!(
        bench_interpreter || cfg!(feature = "jit"),
        "JIT benchmark shards require the jit feature"
    );

    // The mainnet contracts take roughly half the JIT time. Filter before fixture loading and JIT
    // setup.
    let benches = evm_bench::BENCHES
        .iter()
        .copied()
        .filter(|bench| match shard.as_deref() {
            Some("jit") => !bench.mainnet,
            Some("jit-mainnet") => bench.mainnet,
            _ => true,
        })
        .collect::<Vec<_>>();
    let suites =
        fixture::Suites::load(benches.iter().filter_map(|bench| bench.transaction_fixture_path()));
    let cases = expand_cases(&benches, &suites);

    let bench_revm = bench_interpreter && env::var_os("EVM2_BENCH_REVM").is_some();
    #[cfg(feature = "guillotine")]
    let bench_guillotine = bench_interpreter && env::var_os("EVM2_BENCH_GUILLOTINE").is_some();
    #[cfg(feature = "guillotine")]
    let bench_guillotine_cold =
        bench_interpreter && env::var_os("EVM2_BENCH_GUILLOTINE_COLD").is_some();
    #[cfg(feature = "guillotine")]
    let bench_guillotine_jit = env::var_os("EVM2_BENCH_GUILLOTINE_JIT").is_some();

    #[cfg(feature = "jit")]
    let mut jit_compiler = (shard.as_deref() != Some("interpreter")).then(jit::Compiler::new);

    for bench in &cases {
        match bench.kind {
            BenchCaseKind::Transaction { .. } => {
                if bench_interpreter {
                    let prepared = support::PreparedBench::load(bench, &suites);
                    prepared.sanity_check();
                    prepared.bench(&mut group);
                }

                #[cfg(feature = "jit")]
                if let Some(compiler) = &mut jit_compiler
                    && let Some(prepared) = jit::PreparedBench::load(bench, &suites, compiler)
                {
                    prepared.sanity_check();
                    prepared.bench(&mut group);
                }

                if bench_revm {
                    let prepared = revm::PreparedBench::load(bench, &suites);
                    prepared.sanity_check();
                    prepared.bench(&mut group);
                }

                #[cfg(feature = "guillotine")]
                if bench_guillotine || bench_guillotine_cold {
                    let prepared = guillotine::PreparedBench::load(bench, &suites, false);
                    prepared.sanity_check(bench_guillotine_cold);
                    if bench_guillotine {
                        prepared.bench_warm(&mut group);
                    }
                    if bench_guillotine_cold {
                        prepared.bench_cold(&mut group);
                    }
                }

                #[cfg(feature = "guillotine")]
                if bench_guillotine_jit {
                    let prepared = guillotine::PreparedBench::load(bench, &suites, true);
                    prepared.sanity_check(false);
                    prepared.bench_jit(&mut group);
                }
            }
            BenchCaseKind::BlockchainReplay if !bench_interpreter => {}
            BenchCaseKind::BlockchainReplay => {
                let prepared = mainnet::PreparedBench::load(bench);
                prepared.sanity_check();

                let revm_prepared = bench_revm.then(|| {
                    let prepared = mainnet_revm::PreparedBench::load(bench);
                    prepared.sanity_check();
                    prepared
                });

                #[cfg(feature = "guillotine")]
                let guillotine_prepared = (bench_guillotine || bench_guillotine_cold).then(|| {
                    let prepared = mainnet_guillotine::PreparedBench::load(bench);
                    prepared.sanity_check();
                    prepared
                });

                apply_replay_budget(&mut group);
                prepared.bench(&mut group);
                if let Some(revm_prepared) = &revm_prepared {
                    revm_prepared.bench(&mut group);
                }
                #[cfg(feature = "guillotine")]
                if let Some(guillotine_prepared) = &guillotine_prepared {
                    guillotine_prepared.bench(&mut group);
                }
                apply_default_budget(&mut group);
            }
        }
    }

    group.finish();
}

fn apply_default_budget(group: &mut BenchmarkGroup<'_, WallTime>) {
    group.warm_up_time(WARM_UP);
    group.measurement_time(MEASUREMENT);
    group.sample_size(SAMPLE_SIZE);
}

fn apply_replay_budget(group: &mut BenchmarkGroup<'_, WallTime>) {
    group.warm_up_time(REPLAY_WARM_UP);
    group.measurement_time(Duration::from_secs(env_or(
        "EVM2_BENCH_REPLAY_MEASUREMENT_SECS",
        REPLAY_MEASUREMENT_SECS,
    )));
    group.sample_size(env_or("EVM2_BENCH_REPLAY_SAMPLES", REPLAY_SAMPLE_SIZE));
}

fn env_or<T: std::str::FromStr>(name: &str, fallback: T) -> T {
    env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(fallback)
}

fn expand_cases(benches: &[evm_bench::Bench], suites: &fixture::Suites) -> Vec<BenchCase> {
    let mut cases = Vec::new();
    for bench in benches {
        match bench.kind {
            BenchKind::Transaction { spec } => {
                cases.push(BenchCase::transaction(bench.name, spec, bench.fixture_path, bench.jit));
            }
            BenchKind::TransactionSuite { spec } => {
                let suite = suites.get(bench.fixture_path);
                cases.extend(suite.case_names().map(|name| {
                    BenchCase::transaction(name.to_owned(), spec, bench.fixture_path, bench.jit)
                }));
            }
            BenchKind::BlockchainReplay => {
                cases.push(BenchCase::blockchain_replay(bench.name, bench.fixture_path));
            }
        }
    }
    cases
}

criterion_group!(benches, evm);
criterion_main!(benches);
