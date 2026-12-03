use crate::{
    fixture::workspace_path,
    guillotine::{
        GAccessListEntry, GAccount, GAuthorization, GBlock, GBlockEnv, GBlockHash, GStorageEntry,
        GTx, GTxOutcome, GWithdrawal, guillotine_bench_replay_db_clone,
        guillotine_bench_replay_db_free, guillotine_bench_replay_execute,
        guillotine_bench_replay_prepared_free, guillotine_bench_replay_prepared_new, spec_code,
        u256_be,
    },
};
use alloy_eips::{
    eip7002::WITHDRAWAL_REQUEST_PREDEPLOY_CODE, eip7251::CONSOLIDATION_REQUEST_PREDEPLOY_CODE,
    eip7702::SignedAuthorization,
};
use alloy_primitives::{Address, B256, U256};
use criterion::{BatchSize, BenchmarkGroup, black_box, measurement::WallTime};
use evm2::{
    SpecId,
    evm::{CONSOLIDATION_REQUEST_ADDRESS, WITHDRAWAL_REQUEST_ADDRESS},
};
use evm2_cli::{
    evm_bench::BenchCase,
    replay_bench::{BlockOutcome, ReplayFixture, ReplayOutcome, TxOutcome, diff},
};
use evm2_eest::blockchaintest::{
    Block, BlockHeader, Transaction, Withdrawal, blob_params,
};
use std::{borrow::Cow, collections::BTreeMap, ffi::c_void, path::Path, ptr};

const ONE_GWEI: u64 = 1_000_000_000;

pub(crate) struct PreparedBench {
    name: Cow<'static, str>,
    fixture: ReplayFixture,
    ptr: *mut c_void,
    block_numbers: Vec<u64>,
    header_gas: Vec<u64>,
    tx_counts: Vec<usize>,
    total_txs: usize,
}

impl Drop for PreparedBench {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { guillotine_bench_replay_prepared_free(self.ptr) };
        }
    }
}

struct ReplayDbGuard {
    ptr: *mut c_void,
}

impl Drop for ReplayDbGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { guillotine_bench_replay_db_free(self.ptr) };
        }
    }
}

fn block_header(block: &Block) -> &BlockHeader {
    block
        .block_header
        .as_ref()
        .or_else(|| block.rlp_decoded.as_ref().and_then(|d| d.block_header.as_ref()))
        .expect("replay block header required")
}

fn block_transactions(block: &Block) -> &[Transaction] {
    if let Some(txs) = &block.transactions
        && !txs.is_empty()
    {
        return txs;
    }
    block.rlp_decoded.as_ref().map(|d| d.transactions.as_slice()).unwrap_or_default()
}

fn block_withdrawals(block: &Block) -> &[Withdrawal] {
    if let Some(ws) = &block.withdrawals
        && !ws.is_empty()
    {
        return ws;
    }
    block.rlp_decoded.as_ref().map(|d| d.withdrawals.as_slice()).unwrap_or_default()
}

impl PreparedBench {
    pub(crate) fn load(bench: &BenchCase) -> Self {
        let path = workspace_path(bench.fixture_path);
        let fixture = ReplayFixture::load(&path);
        let suite = evm2_eest::read_blockchain_fixture(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let (case_name, case) = suite.0.first_key_value().expect("fixture must contain a case");
        let spec = fixture.spec();
        let spec_id = spec_code(spec);

        // Mirror evm2_eest::blockchaintest::pre_state: inject Prague request predeploys if captured
        let mut pre_map: BTreeMap<Address, (U256, u64, Vec<u8>, Vec<(U256, U256)>)> =
            BTreeMap::new();
        for (addr, acc) in &case.pre.0 {
            let slots: Vec<(U256, U256)> = acc.storage.iter().map(|(k, v)| (*k, *v)).collect();
            pre_map.insert(*addr, (acc.balance, acc.nonce.saturating_to::<u64>(), acc.code.to_vec(), slots));
        }
        if case.genesis_block_header.state_root.is_zero() && spec.enables(SpecId::PRAGUE) {
            for (addr, code) in [
                (WITHDRAWAL_REQUEST_ADDRESS, WITHDRAWAL_REQUEST_PREDEPLOY_CODE.to_vec()),
                (CONSOLIDATION_REQUEST_ADDRESS, CONSOLIDATION_REQUEST_PREDEPLOY_CODE.to_vec()),
            ] {
                pre_map.entry(addr).or_insert_with(|| (U256::ZERO, 1, code, Vec::new()));
            }
        }

        let mut storages: Vec<Vec<GStorageEntry>> = Vec::with_capacity(pre_map.len());
        let mut codes: Vec<Vec<u8>> = Vec::with_capacity(pre_map.len());
        let mut raw_accounts: Vec<GAccount> = Vec::with_capacity(pre_map.len());
        for (addr, (bal, nonce, code, slots)) in pre_map {
            let st: Vec<GStorageEntry> =
                slots.into_iter().map(|(k, v)| GStorageEntry { slot: u256_be(k), value: u256_be(v) }).collect();
            storages.push(st);
            codes.push(code);
            let st_ref = storages.last().unwrap();
            let code_ref = codes.last().unwrap();
            raw_accounts.push(GAccount {
                address: addr.0.0,
                balance: u256_be(bal),
                nonce,
                code_ptr: if code_ref.is_empty() { ptr::null() } else { code_ref.as_ptr() },
                code_len: code_ref.len(),
                storage_ptr: if st_ref.is_empty() { ptr::null() } else { st_ref.as_ptr() },
                storage_len: st_ref.len(),
            });
        }

        let mut hashes: Vec<GBlockHash> = case
            .block_hashes
            .iter()
            .map(|bh| GBlockHash { block_number: bh.number.saturating_to::<u64>(), hash: bh.hash.0 })
            .collect();
        hashes.push(GBlockHash {
            block_number: case.genesis_block_header.number.saturating_to::<u64>(),
            hash: case.genesis_block_header.hash.0,
        });

        let mut parent_hash = case.genesis_block_header.hash;
        let mut parent_excess_blob_gas =
            case.genesis_block_header.excess_blob_gas.unwrap_or_default().saturating_to::<u64>();

        let mut block_numbers = Vec::with_capacity(case.blocks.len());
        let mut header_gas = Vec::with_capacity(case.blocks.len());
        let mut tx_counts = Vec::with_capacity(case.blocks.len());
        let mut total_txs = 0usize;

        // Backing buffers kept alive across the FFI constructor call
        struct BlockBacking {
            tx_inputs: Vec<Vec<u8>>,
            al_keys: Vec<Vec<Vec<[u8; 32]>>>,
            al_entries: Vec<Vec<GAccessListEntry>>,
            blob_hashes: Vec<Vec<[u8; 32]>>,
            auths: Vec<Vec<GAuthorization>>,
            txs: Vec<GTx>,
            withdrawals: Vec<GWithdrawal>,
        }
        let mut backings: Vec<BlockBacking> = Vec::with_capacity(case.blocks.len());
        let mut raw_blocks: Vec<GBlock> = Vec::with_capacity(case.blocks.len());

        for blk in &case.blocks {
            let hdr = block_header(blk);
            let excess_blob_gas = hdr
                .excess_blob_gas
                .map(|g| g.saturating_to::<u64>())
                .unwrap_or(parent_excess_blob_gas);
            let blob_base_fee = blob_params(Path::new(case_name), case_name, case, hdr)
                .expect("replay fixture blob schedule required")
                .map_or(1, |params| params.calc_blob_fee(excess_blob_gas) as u64);

            let env = GBlockEnv {
                number: hdr.number.saturating_to::<u64>(),
                timestamp: hdr.timestamp.saturating_to::<u64>(),
                gas_limit: hdr.gas_limit.saturating_to::<u64>(),
                base_fee: hdr.base_fee_per_gas.unwrap_or_default().saturating_to::<u64>(),
                blob_base_fee,
                chain_id: 1,
                coinbase: hdr.coinbase.0.0,
                prev_randao: hdr.mix_hash.0,
                difficulty: u256_be(hdr.difficulty),
                parent_beacon_root: hdr.parent_beacon_block_root.map(|b| b.0).unwrap_or([0u8; 32]),
                has_parent_beacon_root: u8::from(hdr.parent_beacon_block_root.is_some()),
                parent_hash: parent_hash.0,
                has_parent_hash: 1,
                block_hash: hdr.hash.0,
            };

            let raw_txs = block_transactions(blk);
            block_numbers.push(env.number);
            header_gas.push(hdr.gas_used.saturating_to::<u64>());
            tx_counts.push(raw_txs.len());
            total_txs += raw_txs.len();

            let mut bb = BlockBacking {
                tx_inputs: Vec::with_capacity(raw_txs.len()),
                al_keys: Vec::with_capacity(raw_txs.len()),
                al_entries: Vec::with_capacity(raw_txs.len()),
                blob_hashes: Vec::with_capacity(raw_txs.len()),
                auths: Vec::with_capacity(raw_txs.len()),
                txs: Vec::with_capacity(raw_txs.len()),
                withdrawals: Vec::new(),
            };

            for raw in raw_txs {
                let tx_type = raw.transaction_type.map(|t| t.saturating_to::<u8>()).unwrap_or(0);
                bb.tx_inputs.push(raw.data.to_vec());

                let mut keys_per_entry: Vec<Vec<[u8; 32]>> = Vec::new();
                let mut entries: Vec<GAccessListEntry> = Vec::new();
                if tx_type != 0
                    && let Some(al) = &raw.access_list
                {
                    keys_per_entry.reserve(al.len());
                    entries.reserve(al.len());
                    for item in al {
                        let ks: Vec<[u8; 32]> = item.storage_keys.iter().map(|b| b.0).collect();
                        keys_per_entry.push(ks);
                    }
                    for (item, ks) in al.iter().zip(keys_per_entry.iter()) {
                        entries.push(GAccessListEntry {
                            address: item.address.0.0,
                            keys_ptr: if ks.is_empty() { ptr::null() } else { ks.as_ptr() },
                            keys_len: ks.len(),
                        });
                    }
                }
                bb.al_keys.push(keys_per_entry);
                bb.al_entries.push(entries);

                let bhs: Vec<[u8; 32]> =
                    raw.blob_versioned_hashes.iter().map(|b| b.0).collect();
                bb.blob_hashes.push(bhs);

                let mut auth_vec: Vec<GAuthorization> = Vec::new();
                if let Some(auth_list) = &raw.authorization_list {
                    for a in auth_list {
                        let sa: SignedAuthorization = serde_json::from_value(a.value.clone())
                            .expect("replay auth must decode");
                        auth_vec.push(GAuthorization {
                            chain_id: u256_be(*sa.chain_id()),
                            address: sa.address().0.0,
                            nonce: sa.nonce(),
                            y_parity: sa.y_parity(),
                            r: u256_be(sa.r()),
                            s: u256_be(sa.s()),
                        });
                    }
                }
                bb.auths.push(auth_vec);
            }

            for (i, raw) in raw_txs.iter().enumerate() {
                let tx_type = raw.transaction_type.map(|t| t.saturating_to::<u8>()).unwrap_or(0);
                let input_ref = &bb.tx_inputs[i];
                let al_ref = &bb.al_entries[i];
                let bh_ref = &bb.blob_hashes[i];
                let auth_ref = &bb.auths[i];
                let is_1559 = matches!(tx_type, 2..=4);
                bb.txs.push(GTx {
                    tx_type,
                    from: raw.sender.expect("sender required").0.0,
                    to: raw.to.map(|a| a.0.0).unwrap_or([0u8; 20]),
                    has_to: u8::from(raw.to.is_some()),
                    nonce: raw.nonce.saturating_to::<u64>(),
                    has_nonce: 1,
                    gas_limit: raw.gas_limit.saturating_to::<u64>(),
                    gas_price: u256_be(raw.gas_price.unwrap_or_default()),
                    max_fee_per_gas: u256_be(raw.max_fee_per_gas.unwrap_or_default()),
                    has_max_fee: u8::from(is_1559),
                    max_priority_fee_per_gas: u256_be(
                        raw.max_priority_fee_per_gas.unwrap_or_default(),
                    ),
                    value: u256_be(raw.value),
                    input_ptr: if input_ref.is_empty() { ptr::null() } else { input_ref.as_ptr() },
                    input_len: input_ref.len(),
                    access_list_ptr: if al_ref.is_empty() { ptr::null() } else { al_ref.as_ptr() },
                    access_list_len: al_ref.len(),
                    blob_hashes_ptr: if bh_ref.is_empty() { ptr::null() } else { bh_ref.as_ptr() },
                    blob_hashes_len: bh_ref.len(),
                    max_fee_per_blob_gas: u256_be(raw.max_fee_per_blob_gas.unwrap_or_default()),
                    has_max_fee_per_blob_gas: u8::from(raw.max_fee_per_blob_gas.is_some()),
                    auths_ptr: if auth_ref.is_empty() { ptr::null() } else { auth_ref.as_ptr() },
                    auths_len: auth_ref.len(),
                });
            }

            bb.withdrawals = block_withdrawals(blk)
                .iter()
                .map(|w| GWithdrawal {
                    address: w.address.0.0,
                    amount_wei: u256_be(w.amount.saturating_mul(U256::from(ONE_GWEI))),
                })
                .collect();

            backings.push(bb);
            let bb_ref = backings.last().unwrap();
            raw_blocks.push(GBlock {
                env,
                txs_ptr: if bb_ref.txs.is_empty() { ptr::null() } else { bb_ref.txs.as_ptr() },
                txs_len: bb_ref.txs.len(),
                withdrawals_ptr: if bb_ref.withdrawals.is_empty() {
                    ptr::null()
                } else {
                    bb_ref.withdrawals.as_ptr()
                },
                withdrawals_len: bb_ref.withdrawals.len(),
            });

            parent_hash = hdr.hash;
            if let Some(excess) = hdr.excess_blob_gas {
                parent_excess_blob_gas = excess.saturating_to::<u64>();
            }
        }

        let ptr = unsafe {
            guillotine_bench_replay_prepared_new(
                spec_id,
                raw_accounts.as_ptr(),
                raw_accounts.len(),
                hashes.as_ptr(),
                hashes.len(),
                raw_blocks.as_ptr(),
                raw_blocks.len(),
            )
        };
        drop(backings);
        drop(storages);
        drop(codes);
        assert!(!ptr.is_null(), "{} guillotine_bench_replay_prepared_new failed", bench.name);

        Self {
            name: bench.name.clone(),
            fixture,
            ptr,
            block_numbers,
            header_gas,
            tx_counts,
            total_txs,
        }
    }

    pub(crate) fn run_guillotine_only(&self) {
        let db = ReplayDbGuard { ptr: unsafe { guillotine_bench_replay_db_clone(self.ptr) } };
        assert!(!db.ptr.is_null());
        let rc = unsafe {
            guillotine_bench_replay_execute(self.ptr, db.ptr, ptr::null_mut(), 0, ptr::null_mut())
        };
        assert_eq!(rc, 0);
    }

    pub(crate) fn sanity_check(&self) {
        let evm2_outcome = self.fixture.replay_evm2();
        let db = ReplayDbGuard { ptr: unsafe { guillotine_bench_replay_db_clone(self.ptr) } };
        assert!(!db.ptr.is_null(), "{} replay_db_clone failed", self.name);

        let mut tx_outs = vec![GTxOutcome::default(); self.total_txs];
        let mut block_gas = vec![0u64; self.block_numbers.len()];
        let rc = unsafe {
            guillotine_bench_replay_execute(
                self.ptr,
                db.ptr,
                tx_outs.as_mut_ptr(),
                tx_outs.len(),
                block_gas.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0, "{} guillotine replay failed (rc={rc})", self.name);

        let mut g_outcome = ReplayOutcome::default();
        let mut cursor = 0usize;
        for (i, &num) in self.block_numbers.iter().enumerate() {
            let count = self.tx_counts[i];
            let mut txs = Vec::with_capacity(count);
            let mut exec_gas = 0u64;
            for j in 0..count {
                let o = tx_outs[cursor + j];
                exec_gas = exec_gas.saturating_add(o.gas_pre_refund);
                txs.push(TxOutcome {
                    gas_used: o.gas_used,
                    success: o.success != 0,
                    logs: o.logs_count as usize,
                    logs_digest: B256::from(o.logs_digest),
                });
            }
            cursor += count;
            g_outcome.blocks.push(BlockOutcome {
                number: num,
                header_gas_used: self.header_gas[i],
                gas_used: block_gas[i],
                execution_gas_used: exec_gas,
                state_gas_used: 0,
                block_gas_used: block_gas[i],
                txs,
            });
        }

        let mismatches = diff(&evm2_outcome, &g_outcome);
        assert!(
            mismatches.is_empty(),
            "{} evm2/guillotine replay differ on {} entries: {:#?}",
            self.name,
            mismatches.len(),
            &mismatches[..mismatches.len().min(10)]
        );
        eprintln!(
            "[guillotine-replay] {} PARITY OK: {} blocks, {} txs, {} total gas (0 mismatches vs evm2)",
            self.name,
            g_outcome.blocks.len(),
            g_outcome.transactions(),
            g_outcome.gas_used(),
        );
    }

    /// Times only 10-block cold execution (fresh Evm + empty DispatchCache inside timer),
    /// with pre-state DB clone outside timer — exact counterpart to `mainnet.rs` and `mainnet_revm.rs`.
    pub(crate) fn bench(&self, group: &mut BenchmarkGroup<'_, WallTime>) {
        let prepared_ptr = self.ptr;
        group.bench_function(format!("{}/replay/guillotine", self.name), |b| {
            b.iter_batched_ref(
                || ReplayDbGuard { ptr: unsafe { guillotine_bench_replay_db_clone(prepared_ptr) } },
                |db| {
                    let rc = unsafe {
                        guillotine_bench_replay_execute(
                            prepared_ptr,
                            db.ptr,
                            ptr::null_mut(),
                            0,
                            ptr::null_mut(),
                        )
                    };
                    assert_eq!(rc, 0);
                    black_box(rc)
                },
                BatchSize::PerIteration,
            );
        });
    }
}
