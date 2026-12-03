use crate::fixture::{Case, Suites};
use alloy_primitives::{B256, Bytes, Keccak256, Log, U256};
use criterion::{BatchSize, BenchmarkGroup, black_box, measurement::WallTime};
use evm2::{
    BaseEvmTypes, Evm, Precompiles, SpecId,
    ethereum::ethereum_tx_registry,
};
use evm2_cli::evm_bench::{BenchCase, JitBench};
use std::{borrow::Cow, ffi::c_void, ptr, slice};

#[repr(C)]
pub(crate) struct GStorageEntry {
    pub(crate) slot: [u8; 32],
    pub(crate) value: [u8; 32],
}

#[repr(C)]
pub(crate) struct GAccount {
    pub(crate) address: [u8; 20],
    pub(crate) balance: [u8; 32],
    pub(crate) nonce: u64,
    pub(crate) code_ptr: *const u8,
    pub(crate) code_len: usize,
    pub(crate) storage_ptr: *const GStorageEntry,
    pub(crate) storage_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct GBlockEnv {
    pub(crate) number: u64,
    pub(crate) timestamp: u64,
    pub(crate) gas_limit: u64,
    pub(crate) base_fee: u64,
    pub(crate) blob_base_fee: u64,
    pub(crate) chain_id: u64,
    pub(crate) coinbase: [u8; 20],
    pub(crate) prev_randao: [u8; 32],
    pub(crate) difficulty: [u8; 32],
    pub(crate) parent_beacon_root: [u8; 32],
    pub(crate) has_parent_beacon_root: u8,
    pub(crate) parent_hash: [u8; 32],
    pub(crate) has_parent_hash: u8,
    pub(crate) block_hash: [u8; 32],
}

#[repr(C)]
pub(crate) struct GAccessListEntry {
    pub(crate) address: [u8; 20],
    pub(crate) keys_ptr: *const [u8; 32],
    pub(crate) keys_len: usize,
}

#[repr(C)]
pub(crate) struct GAuthorization {
    pub(crate) chain_id: [u8; 32],
    pub(crate) address: [u8; 20],
    pub(crate) nonce: u64,
    pub(crate) y_parity: u8,
    pub(crate) r: [u8; 32],
    pub(crate) s: [u8; 32],
}

#[repr(C)]
pub(crate) struct GTx {
    pub(crate) tx_type: u8,
    pub(crate) from: [u8; 20],
    pub(crate) to: [u8; 20],
    pub(crate) has_to: u8,
    pub(crate) nonce: u64,
    pub(crate) has_nonce: u8,
    pub(crate) gas_limit: u64,
    pub(crate) gas_price: [u8; 32],
    pub(crate) max_fee_per_gas: [u8; 32],
    pub(crate) has_max_fee: u8,
    pub(crate) max_priority_fee_per_gas: [u8; 32],
    pub(crate) value: [u8; 32],
    pub(crate) input_ptr: *const u8,
    pub(crate) input_len: usize,
    pub(crate) access_list_ptr: *const GAccessListEntry,
    pub(crate) access_list_len: usize,
    pub(crate) blob_hashes_ptr: *const [u8; 32],
    pub(crate) blob_hashes_len: usize,
    pub(crate) max_fee_per_blob_gas: [u8; 32],
    pub(crate) has_max_fee_per_blob_gas: u8,
    pub(crate) auths_ptr: *const GAuthorization,
    pub(crate) auths_len: usize,
}

#[repr(C)]
pub(crate) struct GWithdrawal {
    pub(crate) address: [u8; 20],
    pub(crate) amount_wei: [u8; 32],
}

#[repr(C)]
pub(crate) struct GBlock {
    pub(crate) env: GBlockEnv,
    pub(crate) txs_ptr: *const GTx,
    pub(crate) txs_len: usize,
    pub(crate) withdrawals_ptr: *const GWithdrawal,
    pub(crate) withdrawals_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct GTxOutcome {
    pub(crate) success: u8,
    pub(crate) gas_used: u64,
    pub(crate) gas_pre_refund: u64,
    pub(crate) output_ptr: *const u8,
    pub(crate) output_len: usize,
    pub(crate) logs_count: u64,
    pub(crate) logs_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct GJitStats {
    pub(crate) native_frames: u64,
    pub(crate) interpreted_frames: u64,
    pub(crate) compile_failures: u64,
}

#[repr(C)]
pub(crate) struct GBlockHash {
    pub(crate) block_number: u64,
    pub(crate) hash: [u8; 32],
}

#[link(name = "guillotine_evm2bench")]
unsafe extern "C" {
    pub(crate) fn guillotine_bench_tx_prepared_new(
        spec_id: u8,
        enable_jit: u8,
        env: *const GBlockEnv,
        accounts_ptr: *const GAccount,
        accounts_len: usize,
        raw_tx: *const GTx,
        out_jit_stats: *mut GJitStats,
    ) -> *mut c_void;
    pub(crate) fn guillotine_bench_tx_prepared_free(ptr: *mut c_void);
    pub(crate) fn guillotine_bench_tx_runner_new(prepared: *mut c_void) -> *mut c_void;
    pub(crate) fn guillotine_bench_tx_runner_run(
        prepared: *mut c_void,
        runner: *mut c_void,
        out: *mut GTxOutcome,
    ) -> i32;
    pub(crate) fn guillotine_bench_tx_cold_run(
        prepared: *mut c_void,
        runner: *mut c_void,
        out: *mut GTxOutcome,
    ) -> i32;
    pub(crate) fn guillotine_bench_tx_runner_free(runner: *mut c_void);
    pub(crate) fn guillotine_bench_jit_compile(
        spec_id: u8,
        code_ptr: *const u8,
        code_len: usize,
    ) -> i32;
    pub(crate) fn guillotine_bench_replay_prepared_new(
        spec_id: u8,
        accounts_ptr: *const GAccount,
        accounts_len: usize,
        hashes_ptr: *const GBlockHash,
        hashes_len: usize,
        blocks_ptr: *const GBlock,
        blocks_len: usize,
    ) -> *mut c_void;
    pub(crate) fn guillotine_bench_replay_prepared_free(ptr: *mut c_void);
    pub(crate) fn guillotine_bench_replay_db_clone(prepared: *mut c_void) -> *mut c_void;
    pub(crate) fn guillotine_bench_replay_db_free(db: *mut c_void);
    pub(crate) fn guillotine_bench_replay_execute(
        prepared: *mut c_void,
        db: *mut c_void,
        out_txs_ptr: *mut GTxOutcome,
        out_txs_cap: usize,
        out_block_gas_ptr: *mut u64,
    ) -> i32;
}

pub(crate) fn spec_code(spec: SpecId) -> u8 {
    match spec {
        SpecId::ISTANBUL => 0,
        SpecId::BERLIN => 1,
        SpecId::CANCUN => 2,
        SpecId::PRAGUE => 3,
        SpecId::OSAKA => 4,
        other => panic!("unsupported guillotine bench spec: {other:?}"),
    }
}

pub(crate) fn u256_be(v: U256) -> [u8; 32] {
    v.to_be_bytes::<32>()
}

fn logs_digest(logs: &[Log]) -> [u8; 32] {
    let mut hasher = Keccak256::new();
    for log in logs {
        hasher.update(log.address);
        hasher.update((log.data.topics().len() as u64).to_be_bytes());
        for topic in log.data.topics() {
            hasher.update(topic);
        }
        hasher.update((log.data.data.len() as u64).to_be_bytes());
        hasher.update(&log.data.data);
    }
    hasher.finalize().0
}

pub(crate) struct PreparedBench {
    name: Cow<'static, str>,
    spec: SpecId,
    spec_id: u8,
    jit_mode: JitBench,
    enable_jit: bool,
    ptr: *mut c_void,
    jit_stats: GJitStats,
    entry_bytecode: Option<Bytes>,
    expected_gas: u64,
    expected_output: Bytes,
    expected_logs_count: u64,
    expected_logs_digest: [u8; 32],
}

impl Drop for PreparedBench {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { guillotine_bench_tx_prepared_free(self.ptr) };
        }
    }
}

struct RunnerGuard {
    ptr: *mut c_void,
}

impl Drop for RunnerGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { guillotine_bench_tx_runner_free(self.ptr) };
        }
    }
}

impl PreparedBench {
    pub(crate) fn load(bench: &BenchCase, suites: &Suites, enable_jit: bool) -> Self {
        let spec = bench.transaction_spec().expect("transaction benchmark must have a spec");
        let spec_id = spec_code(spec);
        let suite = suites.get(bench.fixture_path);
        let case = suite.case(&bench.name, spec);

        // Run evm2 once here to capture exact ground-truth (success, gas_used, output, logs)
        // for zero-tolerance differential parity verification in sanity_check().
        let mut evm2_vm = Evm::<'static, BaseEvmTypes>::new(
            spec,
            case.block(),
            ethereum_tx_registry(spec),
            case.state(),
            Precompiles::base(spec),
        );
        let evm2_tx = case.tx();
        let evm2_res = evm2_vm
            .transact(&evm2_tx)
            .map(evm2::ExecutedTx::commit)
            .unwrap_or_else(|err| panic!("{} evm2 reference tx failed: {err:?}", bench.name));
        assert!(evm2_res.is_success(), "{} evm2 reference tx did not succeed", bench.name);

        let (env, storages, accounts, raw_tx, _input_buf) = build_ffi_inputs(&case);
        let mut jit_stats = GJitStats::default();
        let ptr = unsafe {
            guillotine_bench_tx_prepared_new(
                spec_id,
                u8::from(enable_jit),
                &env,
                accounts.as_ptr(),
                accounts.len(),
                &raw_tx,
                &mut jit_stats,
            )
        };
        drop(storages);
        assert!(!ptr.is_null(), "{} guillotine_bench_tx_prepared_new failed", bench.name);

        Self {
            name: bench.name.clone(),
            spec,
            spec_id,
            jit_mode: bench.jit,
            enable_jit,
            ptr,
            jit_stats,
            entry_bytecode: case.entry_bytecode_always(),
            expected_gas: evm2_res.tx_gas_used(),
            expected_output: evm2_res.output,
            expected_logs_count: evm2_res.logs.len() as u64,
            expected_logs_digest: logs_digest(&evm2_res.logs),
        }
    }

    pub(crate) fn load_isolated(bench: &BenchCase, suites: &Suites, enable_jit: bool) -> Self {
        let spec = bench.transaction_spec().expect("transaction benchmark must have a spec");
        let spec_id = spec_code(spec);
        let suite = suites.get(bench.fixture_path);
        let case = suite.case(&bench.name, spec);
        let (env, storages, accounts, raw_tx, _input_buf) = build_ffi_inputs(&case);
        let mut jit_stats = GJitStats::default();
        let ptr = unsafe {
            guillotine_bench_tx_prepared_new(
                spec_id,
                u8::from(enable_jit),
                &env,
                accounts.as_ptr(),
                accounts.len(),
                &raw_tx,
                &mut jit_stats,
            )
        };
        drop(storages);
        assert!(!ptr.is_null());
        Self {
            name: bench.name.clone(),
            spec,
            spec_id,
            jit_mode: bench.jit,
            enable_jit,
            ptr,
            jit_stats,
            entry_bytecode: case.entry_bytecode_always(),
            expected_gas: 0,
            expected_output: Bytes::new(),
            expected_logs_count: 0,
            expected_logs_digest: [0u8; 32],
        }
    }

    pub(crate) fn run_once_only(&self, cold: bool) {
        let runner = RunnerGuard { ptr: unsafe { guillotine_bench_tx_runner_new(self.ptr) } };
        assert!(!runner.ptr.is_null());
        let mut out = GTxOutcome::default();
        let rc = unsafe {
            if cold {
                guillotine_bench_tx_cold_run(self.ptr, runner.ptr, &mut out)
            } else {
                guillotine_bench_tx_runner_run(self.ptr, runner.ptr, &mut out)
            }
        };
        assert_eq!(rc, 0);
        assert_eq!(out.success, 1);
    }

    pub(crate) fn is_pure_native_jit(&self) -> bool {
        self.enable_jit
            && self.jit_stats.native_frames > 0
            && self.jit_stats.interpreted_frames == 0
            && self.jit_stats.compile_failures == 0
    }

    pub(crate) fn sanity_check(&self, check_cold: bool) {
        // Warm (or JIT) parity check vs evm2
        {
            let runner = RunnerGuard { ptr: unsafe { guillotine_bench_tx_runner_new(self.ptr) } };
            assert!(!runner.ptr.is_null(), "{} runner_new failed", self.name);
            let mut out = GTxOutcome::default();
            let rc = unsafe { guillotine_bench_tx_runner_run(self.ptr, runner.ptr, &mut out) };
            assert_eq!(rc, 0, "{} guillotine run failed (rc={rc})", self.name);
            self.assert_outcome("warm/jit", &out);
        }

        // 100% cold parity check vs evm2
        if check_cold && !self.enable_jit {
            let runner = RunnerGuard { ptr: unsafe { guillotine_bench_tx_runner_new(self.ptr) } };
            assert!(!runner.ptr.is_null(), "{} cold runner_new failed", self.name);
            let mut out = GTxOutcome::default();
            let rc = unsafe { guillotine_bench_tx_cold_run(self.ptr, runner.ptr, &mut out) };
            assert_eq!(rc, 0, "{} guillotine cold run failed (rc={rc})", self.name);
            self.assert_outcome("cold", &out);
        }

        if self.enable_jit {
            eprintln!(
                "[guillotine-jit] {} ({:?}): native={} interp={} fail={} pure_native={}",
                self.name,
                self.spec,
                self.jit_stats.native_frames,
                self.jit_stats.interpreted_frames,
                self.jit_stats.compile_failures,
                self.is_pure_native_jit(),
            );
        }
    }

    fn assert_outcome(&self, label: &str, out: &GTxOutcome) {
        assert_eq!(out.success, 1, "{} guillotine({label}) did not succeed", self.name);
        assert_eq!(
            out.gas_used, self.expected_gas,
            "{} guillotine({label}) gas_used mismatch vs evm2: got {} expected {}",
            self.name, out.gas_used, self.expected_gas
        );
        let out_slice = if out.output_len > 0 && !out.output_ptr.is_null() {
            unsafe { slice::from_raw_parts(out.output_ptr, out.output_len) }
        } else {
            &[]
        };
        assert_eq!(
            out_slice,
            self.expected_output.as_ref(),
            "{} guillotine({label}) output bytes mismatch vs evm2",
            self.name
        );
        assert_eq!(
            out.logs_count, self.expected_logs_count,
            "{} guillotine({label}) logs_count mismatch vs evm2",
            self.name
        );
        assert_eq!(
            B256::from(out.logs_digest),
            B256::from(self.expected_logs_digest),
            "{} guillotine({label}) logs_digest mismatch vs evm2",
            self.name
        );
    }

    pub(crate) fn bench_warm(&self, group: &mut BenchmarkGroup<'_, WallTime>) {
        let prepared_ptr = self.ptr;
        group.bench_function(format!("{}/guillotine", self.name), |b| {
            b.iter_batched(
                || RunnerGuard { ptr: unsafe { guillotine_bench_tx_runner_new(prepared_ptr) } },
                |runner| {
                    let rc = unsafe {
                        guillotine_bench_tx_runner_run(prepared_ptr, runner.ptr, std::ptr::null_mut())
                    };
                    assert_eq!(rc, 0);
                    black_box((rc, runner))
                },
                BatchSize::SmallInput,
            );
        });
    }

    pub(crate) fn bench_cold(&self, group: &mut BenchmarkGroup<'_, WallTime>) {
        let prepared_ptr = self.ptr;
        group.bench_function(format!("{}/guillotine-cold", self.name), |b| {
            b.iter_batched(
                || RunnerGuard { ptr: unsafe { guillotine_bench_tx_runner_new(prepared_ptr) } },
                |runner| {
                    let rc = unsafe {
                        guillotine_bench_tx_cold_run(prepared_ptr, runner.ptr, std::ptr::null_mut())
                    };
                    assert_eq!(rc, 0);
                    black_box((rc, runner))
                },
                BatchSize::SmallInput,
            );
        });
    }

    pub(crate) fn bench_jit(&self, group: &mut BenchmarkGroup<'_, WallTime>) {
        if self.jit_mode == JitBench::Skip {
            return;
        }
        if !self.is_pure_native_jit() {
            eprintln!(
                "[guillotine-jit] SKIPPING {}/guillotine-jit/run (not 100% native: {:?})",
                self.name, self.jit_stats
            );
            return;
        }
        if let Some(code) = &self.entry_bytecode {
            let spec_id = self.spec_id;
            group.bench_function(format!("{}/guillotine-jit/compile", self.name), |b| {
                b.iter(|| {
                    let rc = unsafe {
                        guillotine_bench_jit_compile(spec_id, code.as_ptr(), code.len())
                    };
                    assert_eq!(rc, 1, "{} guillotine jit compile failed", self.name);
                    black_box(rc)
                });
            });
        }
        let prepared_ptr = self.ptr;
        group.bench_function(format!("{}/guillotine-jit/run", self.name), |b| {
            b.iter_batched(
                || RunnerGuard { ptr: unsafe { guillotine_bench_tx_runner_new(prepared_ptr) } },
                |runner| {
                    let rc = unsafe {
                        guillotine_bench_tx_runner_run(prepared_ptr, runner.ptr, std::ptr::null_mut())
                    };
                    assert_eq!(rc, 0);
                    black_box((rc, runner))
                },
                BatchSize::SmallInput,
            );
        });
    }
}

fn build_ffi_inputs(
    case: &Case<'_>,
) -> (GBlockEnv, Vec<Vec<GStorageEntry>>, Vec<GAccount>, GTx, Vec<u8>) {
    let unit = case.raw_unit();
    let post = case.raw_post();
    let e = &unit.env;
    let env = GBlockEnv {
        number: e.current_number.saturating_to::<u64>(),
        timestamp: e.current_timestamp.saturating_to::<u64>(),
        gas_limit: e.current_gas_limit.saturating_to::<u64>(),
        base_fee: e.current_base_fee.unwrap_or_default().saturating_to::<u64>(),
        blob_base_fee: 1,
        chain_id: e.current_chain_id.map(|v| v.saturating_to::<u64>()).unwrap_or(1),
        coinbase: e.current_coinbase.0.0,
        prev_randao: e.current_random.map(|b| b.0).unwrap_or([0u8; 32]),
        difficulty: u256_be(e.current_difficulty),
        parent_beacon_root: [0u8; 32],
        has_parent_beacon_root: 0,
        parent_hash: [0u8; 32],
        has_parent_hash: 0,
        block_hash: [0u8; 32],
    };

    let mut storages: Vec<Vec<GStorageEntry>> = Vec::with_capacity(unit.pre.len());
    for account in unit.pre.values() {
        let entries: Vec<GStorageEntry> = account
            .storage
            .iter()
            .map(|(k, v)| GStorageEntry { slot: u256_be(*k), value: u256_be(*v) })
            .collect();
        storages.push(entries);
    }

    let mut accounts: Vec<GAccount> = Vec::with_capacity(unit.pre.len());
    for ((addr, account), st) in unit.pre.iter().zip(storages.iter()) {
        accounts.push(GAccount {
            address: addr.0.0,
            balance: u256_be(account.balance),
            nonce: account.nonce,
            code_ptr: if account.code.is_empty() { ptr::null() } else { account.code.as_ptr() },
            code_len: account.code.len(),
            storage_ptr: if st.is_empty() { ptr::null() } else { st.as_ptr() },
            storage_len: st.len(),
        });
    }

    let raw = &unit.transaction;
    let idx = post.indexes;
    let input_buf = raw.data[idx.data].to_vec();
    let gas_limit = raw.gas_limit[idx.gas].saturating_to::<u64>();
    let value = raw.value[idx.value];
    let gas_price = raw.gas_price.unwrap_or_default();
    let tx = GTx {
        tx_type: 0,
        from: raw.sender.expect("sender required").0.0,
        to: raw.to.map(|a| a.0.0).unwrap_or([0u8; 20]),
        has_to: u8::from(raw.to.is_some()),
        nonce: raw.nonce.saturating_to::<u64>(),
        has_nonce: 1,
        gas_limit,
        gas_price: u256_be(gas_price),
        max_fee_per_gas: [0u8; 32],
        has_max_fee: 0,
        max_priority_fee_per_gas: [0u8; 32],
        value: u256_be(value),
        input_ptr: if input_buf.is_empty() { ptr::null() } else { input_buf.as_ptr() },
        input_len: input_buf.len(),
        access_list_ptr: ptr::null(),
        access_list_len: 0,
        blob_hashes_ptr: ptr::null(),
        blob_hashes_len: 0,
        max_fee_per_blob_gas: [0u8; 32],
        has_max_fee_per_blob_gas: 0,
        auths_ptr: ptr::null(),
        auths_len: 0,
    };

    (env, storages, accounts, tx, input_buf)
}
