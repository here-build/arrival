//! Minimal "Temporal on Arrival" durable-execution example with Redis persistence.
//!
//! Demonstrates how Arrival's stackless trampoline (`Evaluator`) + retrospective provenance
//! log (`SigmaStore`) + `resume_exec` / `replay_with_playback` form a Temporal-style durable
//! workflow engine without `async`/`Pin` or hand-written state machines:
//!
//! 1. **Worker #1** starts workflow `order-42`, executes `fetch-quote` and `charge-card`,
//!    persisting every `MintRecord` to Redis (`RPUSH temporal:wf:order-42:sigma <json>`),
//!    then **crashes** (drops `Evaluator`, `ValueArena`, and `EnvStore` completely).
//! 2. **Worker #2** cold-starts from scratch, loads history from Redis
//!    (`LRANGE temporal:wf:order-42:sigma 0 -1`), replays `fetch-quote` and `charge-card`
//!    without re-executing them (no double-charge!), executes the remaining activities
//!    (`create-shipment`, `notify-customer`), persists them to Redis, and finishes with
//!    end-to-end provenance preserved.
//! 3. **Worker #3** runs strict offline `replay_with_playback` directly from Redis with
//!    zero live calls allowed, proving 100% deterministic reproduction.
//!
//! Run with built-in Redis protocol mock (works anywhere with zero setup):
//! ```bash
//! cargo run -p arrival-provenance --example temporal_redis
//! ```
//!
//! Run against a real local Redis server:
//! ```bash
//! REDIS_ADDR=127.0.0.1:6379 cargo run -p arrival-provenance --example temporal_redis
//! ```

#![forbid(unsafe_code)]

use arrival_core::{
    ExtensionRegistry, SessionSlab, ValueId, expand_program, read_program,
};
use arrival_eval::{
    CapabilityNode, Evaluator, HostCapabilitySpec, HostFnSpec, Vocabulary, core_capability,
};
use arrival_provenance::{
    EvidenceTier, PendingLiveCall, PlaybackSession, ProvenanceRecord, RegionId, ResumeOutcome,
    SigmaStore, json_to_value, replay_with_playback, resume_exec,
};
use arrival_semantic_model::SymbolContractManifest;
use serde_json::{Value as JsonValue, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

// ---------------------------------------------------------------------------
// Workflow definition (ordinary Arrival Scheme — no state machine boilerplate)
// ---------------------------------------------------------------------------

const ORDER_WORKFLOW_SCHEME: &str = r#"
(let* ((order-id "order-42")
       (quote    (fetch-quote order-id))
       (charge   (charge-card order-id (:total quote)))
       (shipment (create-shipment order-id (:tx-id charge)))
       (receipt  (notify-customer order-id (:tracking shipment))))
  {:order    order-id
   :total    (:total quote)
   :tx       (:tx-id charge)
   :tracking (:tracking shipment)
   :notified (:sent receipt)})
"#;

// ---------------------------------------------------------------------------
// Redis persistence abstraction (real RESP2 TCP client + in-memory fallback)
// ---------------------------------------------------------------------------

trait WorkflowStore {
    fn backend_name(&self) -> &str;
    fn del(&mut self, key: &str) -> Result<(), String>;
    fn rpush(&mut self, key: &str, value: &str) -> Result<(), String>;
    fn lrange_all(&mut self, key: &str) -> Result<Vec<String>, String>;
    fn set(&mut self, key: &str, value: &str) -> Result<(), String>;
}

/// Minimal zero-dependency Redis RESP2 client over `std::net::TcpStream`.
struct RedisStore {
    addr: String,
    stream: TcpStream,
}

impl RedisStore {
    fn connect(addr: &str) -> Result<Self, String> {
        let stream = TcpStream::connect(addr)
            .map_err(|e| format!("failed to connect to Redis at {addr}: {e}"))?;
        Ok(Self {
            addr: addr.to_string(),
            stream,
        })
    }

    fn send_cmd(&mut self, parts: &[&str]) -> Result<RespValue, String> {
        let mut buf = format!("*{}\r\n", parts.len());
        for p in parts {
            buf.push_str(&format!("${}\r\n{}\r\n", p.len(), p));
        }
        self.stream
            .write_all(buf.as_bytes())
            .map_err(|e| format!("redis write failed: {e}"))?;
        self.stream
            .flush()
            .map_err(|e| format!("redis flush failed: {e}"))?;

        let mut reader = BufReader::new(&self.stream);
        read_resp(&mut reader)
    }
}

#[derive(Debug)]
#[allow(dead_code)]
enum RespValue {
    Simple(String),
    Int(i64),
    Bulk(Option<String>),
    Array(Vec<RespValue>),
}

fn read_line_crlf<R: BufRead>(reader: &mut R) -> Result<String, String> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("redis read failed: {e}"))?;
    Ok(line.trim_end_matches(&['\r', '\n'][..]).to_string())
}

fn read_resp<R: BufRead>(reader: &mut R) -> Result<RespValue, String> {
    let header = read_line_crlf(reader)?;
    let (prefix, rest) = header
        .split_at_checked(1)
        .ok_or_else(|| "empty Redis response".to_string())?;
    match prefix {
        "+" => Ok(RespValue::Simple(rest.to_string())),
        "-" => Err(format!("Redis error: {rest}")),
        ":" => rest
            .parse::<i64>()
            .map(RespValue::Int)
            .map_err(|e| format!("invalid Redis int '{rest}': {e}")),
        "$" => {
            let len: isize = rest
                .parse()
                .map_err(|e| format!("invalid Redis bulk len '{rest}': {e}"))?;
            if len < 0 {
                return Ok(RespValue::Bulk(None));
            }
            let mut data = vec![0u8; len as usize];
            reader
                .read_exact(&mut data)
                .map_err(|e| format!("redis bulk read failed: {e}"))?;
            let mut crlf = [0u8; 2];
            reader
                .read_exact(&mut crlf)
                .map_err(|e| format!("redis crlf read failed: {e}"))?;
            let text =
                String::from_utf8(data).map_err(|e| format!("non-UTF8 Redis bulk value: {e}"))?;
            Ok(RespValue::Bulk(Some(text)))
        }
        "*" => {
            let count: isize = rest
                .parse()
                .map_err(|e| format!("invalid Redis array len '{rest}': {e}"))?;
            let mut items = Vec::with_capacity(count.max(0) as usize);
            for _ in 0..count {
                items.push(read_resp(reader)?);
            }
            Ok(RespValue::Array(items))
        }
        other => Err(format!("unexpected RESP prefix '{other}'")),
    }
}

impl WorkflowStore for RedisStore {
    fn backend_name(&self) -> &str {
        &self.addr
    }

    fn del(&mut self, key: &str) -> Result<(), String> {
        println!("  [REDIS] DEL {key}");
        let _ = self.send_cmd(&["DEL", key])?;
        Ok(())
    }

    fn rpush(&mut self, key: &str, value: &str) -> Result<(), String> {
        println!("  [REDIS] RPUSH {key} ({} bytes)", value.len());
        let _ = self.send_cmd(&["RPUSH", key, value])?;
        Ok(())
    }

    fn lrange_all(&mut self, key: &str) -> Result<Vec<String>, String> {
        println!("  [REDIS] LRANGE {key} 0 -1");
        match self.send_cmd(&["LRANGE", key, "0", "-1"])? {
            RespValue::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    if let RespValue::Bulk(Some(s)) = item {
                        out.push(s);
                    }
                }
                Ok(out)
            }
            other => Err(format!("expected Redis array from LRANGE, got {other:?}")),
        }
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        println!("  [REDIS] SET {key} {value}");
        let _ = self.send_cmd(&["SET", key, value])?;
        Ok(())
    }
}

/// In-memory Redis mock implementing the exact same `DEL`/`RPUSH`/`LRANGE`/`SET` keys.
#[derive(Default)]
struct InMemoryRedisMock {
    lists: HashMap<String, Vec<String>>,
    strings: HashMap<String, String>,
}

impl WorkflowStore for InMemoryRedisMock {
    fn backend_name(&self) -> &str {
        "in-memory Redis mock (set REDIS_ADDR=127.0.0.1:6379 for live Redis)"
    }

    fn del(&mut self, key: &str) -> Result<(), String> {
        println!("  [REDIS-MOCK] DEL {key}");
        self.lists.remove(key);
        self.strings.remove(key);
        Ok(())
    }

    fn rpush(&mut self, key: &str, value: &str) -> Result<(), String> {
        println!("  [REDIS-MOCK] RPUSH {key}\n               {value}");
        self.lists
            .entry(key.to_string())
            .or_default()
            .push(value.to_string());
        Ok(())
    }

    fn lrange_all(&mut self, key: &str) -> Result<Vec<String>, String> {
        let items = self.lists.get(key).cloned().unwrap_or_default();
        println!("  [REDIS-MOCK] LRANGE {key} 0 -1 -> {} record(s)", items.len());
        Ok(items)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        println!("  [REDIS-MOCK] SET {key} {value}");
        self.strings.insert(key.to_string(), value.to_string());
        Ok(())
    }
}

fn sigma_key(workflow_id: &str) -> String {
    format!("temporal:wf:{workflow_id}:sigma")
}

fn status_key(workflow_id: &str) -> String {
    format!("temporal:wf:{workflow_id}:status")
}

fn load_sigma_from_store(
    store: &mut dyn WorkflowStore,
    workflow_id: &str,
    region: &RegionId,
) -> Result<SigmaStore, String> {
    let mut sigma = SigmaStore::new();
    for raw in store.lrange_all(&sigma_key(workflow_id))? {
        let record: ProvenanceRecord = serde_json::from_str(&raw)
            .map_err(|e| format!("corrupt ProvenanceRecord in Redis: {e}"))?;
        sigma.append(region, record);
    }
    Ok(sigma)
}

fn append_record_to_store(
    store: &mut dyn WorkflowStore,
    workflow_id: &str,
    record: &ProvenanceRecord,
) -> Result<(), String> {
    let encoded = serde_json::to_string(record)
        .map_err(|e| format!("failed to serialize ProvenanceRecord: {e}"))?;
    store.rpush(&sigma_key(workflow_id), &encoded)
}

// ---------------------------------------------------------------------------
// Simulated external side-effecting activities + execution counters
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ActivityCounters {
    fetch_quote: AtomicUsize,
    charge_card: AtomicUsize,
    create_shipment: AtomicUsize,
    notify_customer: AtomicUsize,
}

impl ActivityCounters {
    /// Execute a real external activity and return `(json_payload, provenance_point_id)`.
    fn execute(&self, call: &PendingLiveCall) -> (JsonValue, u32) {
        let order_id = call
            .args_json
            .first()
            .and_then(JsonValue::as_str)
            .unwrap_or("unknown");

        match call.op.as_str() {
            "fetch-quote" => {
                let n = self.fetch_quote.fetch_add(1, Ordering::SeqCst) + 1;
                println!("  [ACTIVITY] fetch-quote({order_id}) [exec #{n}] -> total=$149");
                (json!({ "order": order_id, "total": 149 }), 10)
            }
            "charge-card" => {
                let amount = call.args_json.get(1).and_then(JsonValue::as_i64).unwrap_or(0);
                let n = self.charge_card.fetch_add(1, Ordering::SeqCst) + 1;
                println!(
                    "  [ACTIVITY] charge-card({order_id}, ${amount}) [exec #{n}] -> tx-991"
                );
                (json!({ "tx-id": "tx-991", "charged": amount }), 20)
            }
            "create-shipment" => {
                let tx = call
                    .args_json
                    .get(1)
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let n = self.create_shipment.fetch_add(1, Ordering::SeqCst) + 1;
                println!(
                    "  [ACTIVITY] create-shipment({order_id}, {tx}) [exec #{n}] -> TRK-7788"
                );
                (json!({ "tracking": "TRK-7788", "carrier": "fast-post" }), 30)
            }
            "notify-customer" => {
                let tracking = call
                    .args_json
                    .get(1)
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let n = self.notify_customer.fetch_add(1, Ordering::SeqCst) + 1;
                println!(
                    "  [ACTIVITY] notify-customer({order_id}, {tracking}) [exec #{n}] -> sent=true"
                );
                (json!({ "sent": true, "tracking": tracking }), 40)
            }
            other => panic!("unexpected activity '{other}'"),
        }
    }
}

// ---------------------------------------------------------------------------
// Workflow engine wiring (Arrival Vocabulary + Evaluator + PlaybackSession)
// ---------------------------------------------------------------------------

fn build_workflow_vocab(exts: Arc<ExtensionRegistry>) -> (SessionSlab, Vocabulary) {
    let mut slab = SessionSlab::new();
    let core = CapabilityNode::rust(core_capability());
    let activities = CapabilityNode::host(
        HostCapabilitySpec::define("temporal/order-activities")
            .host_fn(HostFnSpec::new(
                1,
                "fetch-quote",
                1,
                Some(1),
                false,
                SymbolContractManifest::source_fn("fetch-quote", true),
            ))
            .host_fn(HostFnSpec::new(
                2,
                "charge-card",
                2,
                Some(2),
                false,
                SymbolContractManifest::source_fn("charge-card", true),
            ))
            .host_fn(HostFnSpec::new(
                3,
                "create-shipment",
                2,
                Some(2),
                false,
                SymbolContractManifest::source_fn("create-shipment", true),
            ))
            .host_fn(HostFnSpec::new(
                4,
                "notify-customer",
                2,
                Some(2),
                false,
                SymbolContractManifest::source_fn("notify-customer", true),
            ))
            .build(),
    );
    let vocab = Vocabulary::assemble(&[core, activities], slab.arena_mut(), exts)
        .expect("assemble workflow vocabulary");
    (slab, vocab)
}

fn spawn_fresh_evaluator(vocab: &Vocabulary, slab: &SessionSlab, src: &str) -> Evaluator {
    // Enable provenance (`prov_armed = true`) so every activity's stamp flows through to the result.
    let (mut eval, scope) = Evaluator::from_vocabulary(vocab, slab.arena().clone(), true);
    let raw = read_program(src, eval.arena_mut()).expect("parse workflow");
    let expanded = expand_program(&raw, eval.arena_mut()).expect("expand workflow");
    eval.start_turn(&scope, &expanded.forms);
    eval
}

enum WorkerExit {
    CrashedAfter {
        live_executed: usize,
    },
    Completed {
        result_datum: String,
        field_provs: Vec<(String, Vec<u32>)>,
        replayed: usize,
        live: usize,
    },
}

fn collect_dict_field_provs(
    arena: &arrival_core::ValueArena,
    dict_id: ValueId,
) -> Vec<(String, Vec<u32>)> {
    arena
        .as_dict(dict_id)
        .unwrap_or(&[])
        .iter()
        .map(|&(k, v)| (arena.format_datum(k), arena.prov.members(arena.prov(v))))
        .collect()
}

/// Run a worker on `workflow_id`, loading existing Σ history from Redis and optionally
/// simulating a crash after `crash_after_live_calls` live activities.
fn run_worker(
    worker_name: &str,
    workflow_id: &str,
    store: &mut dyn WorkflowStore,
    activities: &ActivityCounters,
    crash_after_live_calls: Option<usize>,
) -> WorkerExit {
    println!("\n=== {worker_name} starting on workflow '{workflow_id}' ===");
    let region = RegionId::new(workflow_id);
    let exts = Arc::new(ExtensionRegistry::new());
    let (slab, vocab) = build_workflow_vocab(Arc::clone(&exts));

    // 1. Hydrate retrospective Σ log from Redis.
    let mut sigma = load_sigma_from_store(store, workflow_id, &region).expect("load sigma");
    // 2. Cold-start a brand-new Arrival evaluator on the workflow source.
    let mut eval = spawn_fresh_evaluator(&vocab, &slab, ORDER_WORKFLOW_SCHEME);
    let mut session = PlaybackSession::new(region);
    let mut live_executed = 0usize;

    loop {
        match resume_exec(&mut eval, vocab.chain(), &sigma, &exts, &mut session)
            .expect("resume_exec")
        {
            ResumeOutcome::LiveHostCall(call) => {
                if crash_after_live_calls == Some(live_executed) {
                    println!(
                        "  [CRASH] {worker_name} crashed right before '{}' (Evaluator + ValueArena dropped!)",
                        call.op
                    );
                    return WorkerExit::CrashedAfter { live_executed };
                }

                // Execute the real side-effecting activity.
                let (payload, prov_point) = activities.execute(&call);
                let val_id: ValueId =
                    json_to_value(eval.arena_mut(), &payload, false).expect("decode activity");
                let prov_id = eval.arena_mut().prov.mint(prov_point);
                let stamped_val = eval.arena_mut().merge_provenance(val_id, prov_id);

                // Commit to in-memory Σ and resume the trampoline.
                let mint = session
                    .commit_live_call(
                        &mut eval,
                        &mut sigma,
                        &exts,
                        call,
                        stamped_val,
                        EvidenceTier::Full,
                    )
                    .expect("commit_live_call");

                // Immediately persist the new MintRecord to Redis before stepping further.
                append_record_to_store(store, workflow_id, &ProvenanceRecord::Mint(mint))
                    .expect("persist to redis");
                live_executed += 1;
            }
            ResumeOutcome::Done(res) => {
                let final_val = res.values[0];
                let result_datum = eval.arena().format_datum(final_val);
                let field_provs = collect_dict_field_provs(eval.arena(), final_val);
                store
                    .set(&status_key(workflow_id), "completed")
                    .expect("mark completed");
                return WorkerExit::Completed {
                    result_datum,
                    field_provs,
                    replayed: res.replayed_count,
                    live: res.live_count,
                };
            }
            ResumeOutcome::YieldReadField { handle, key } => {
                panic!("unexpected host field read {handle:?}.{key}");
            }
        }
    }
}

fn main() {
    let workflow_id = "order-42";
    let mut store: Box<dyn WorkflowStore> = match std::env::var("REDIS_ADDR") {
        Ok(addr) if !addr.is_empty() => match RedisStore::connect(&addr) {
            Ok(r) => Box::new(r),
            Err(err) => {
                eprintln!("Warning: {err}; falling back to in-memory Redis mock.");
                Box::new(InMemoryRedisMock::default())
            }
        },
        _ => Box::new(InMemoryRedisMock::default()),
    };

    println!("Temporal-on-Arrival durable execution demo");
    println!("Persistence backend: {}", store.backend_name());

    // Clean any previous run for this workflow_id in Redis.
    store.del(&sigma_key(workflow_id)).expect("del sigma");
    store.del(&status_key(workflow_id)).expect("del status");

    let activities = ActivityCounters::default();

    // 1. Worker #1 executes 2 activities (`fetch-quote`, `charge-card`) and crashes.
    let exit1 = run_worker("Worker #1", workflow_id, store.as_mut(), &activities, Some(2));
    assert!(matches!(exit1, WorkerExit::CrashedAfter { live_executed: 2 }));

    // 2. Worker #2 cold-starts from Redis, replays the first 2, executes the remaining 2.
    let exit2 = run_worker("Worker #2", workflow_id, store.as_mut(), &activities, None);
    let (result_datum, field_provs) = match exit2 {
        WorkerExit::Completed {
            result_datum,
            field_provs,
            replayed,
            live,
        } => {
            println!("\n  [DONE] Worker #2 finished!");
            println!("         replayed from Redis : {replayed} activity(ies)");
            println!("         executed live       : {live} activity(ies)");
            println!("         result              : {result_datum}");
            println!("         field provenance    : {field_provs:?}");
            assert_eq!(replayed, 2);
            assert_eq!(live, 2);
            (result_datum, field_provs)
        }
        WorkerExit::CrashedAfter { .. } => unreachable!(),
    };

    // 3. Worker #3 runs strict offline deterministic replay directly from Redis (0 live calls!).
    println!("\n=== Worker #3 strict offline replay from Redis (zero live calls allowed) ===");
    let region = RegionId::new(workflow_id);
    let exts = Arc::new(ExtensionRegistry::new());
    let (slab, vocab) = build_workflow_vocab(Arc::clone(&exts));
    let sigma = load_sigma_from_store(store.as_mut(), workflow_id, &region).expect("load sigma");
    let mut eval = spawn_fresh_evaluator(&vocab, &slab, ORDER_WORKFLOW_SCHEME);
    let mut session = PlaybackSession::new(region);
    let replay = replay_with_playback(&mut eval, vocab.chain(), &sigma, &exts, &mut session)
        .expect("strict offline replay must succeed");
    let replayed_val = replay.values[0];
    let replayed_datum = eval.arena().format_datum(replayed_val);
    let replayed_field_provs = collect_dict_field_provs(eval.arena(), replayed_val);
    println!(
        "  [REPLAY] replayed={} live={} result={replayed_datum}",
        replay.replayed_count, replay.live_count
    );
    println!("           field provenance: {replayed_field_provs:?}");
    assert_eq!(replay.replayed_count, 4);
    assert_eq!(replay.live_count, 0);
    assert_eq!(replayed_datum, result_datum);
    assert_eq!(replayed_field_provs, field_provs);

    // 4. Verify exactly-once execution across crash + resume + offline replay.
    println!("\n=== Exactly-once activity execution summary ===");
    println!(
        "  fetch-quote     : {} time(s)",
        activities.fetch_quote.load(Ordering::SeqCst)
    );
    println!(
        "  charge-card     : {} time(s)  <-- NOT double-charged across crash!",
        activities.charge_card.load(Ordering::SeqCst)
    );
    println!(
        "  create-shipment : {} time(s)",
        activities.create_shipment.load(Ordering::SeqCst)
    );
    println!(
        "  notify-customer : {} time(s)",
        activities.notify_customer.load(Ordering::SeqCst)
    );
    assert_eq!(activities.fetch_quote.load(Ordering::SeqCst), 1);
    assert_eq!(activities.charge_card.load(Ordering::SeqCst), 1);
    assert_eq!(activities.create_shipment.load(Ordering::SeqCst), 1);
    assert_eq!(activities.notify_customer.load(Ordering::SeqCst), 1);
}
