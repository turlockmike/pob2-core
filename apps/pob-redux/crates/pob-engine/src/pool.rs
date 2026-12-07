//! Parallel calculation pool adapter for pure-Rust `pob2-core`.
//!
//! Unlike LuaJIT (which needed N separate ~240 MB VMs to parallelize sweeps), `pob2-core`
//! executes `nodepower`, `power_report`, and `upgrade` sweeps natively across all CPU cores
//! over a single shared immutable `BaseSnapshot` with zero extra VM memory.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{EngineConfig, EngineHandle, Result};

pub struct EnginePool {
    cfg: EngineConfig,
    size: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PoolStatus {
    pub size: usize,
    pub spawned: usize,
    pub ready: usize,
}

impl EnginePool {
    pub fn new(cfg: EngineConfig, size: usize) -> Self {
        Self { cfg, size: size.max(1) }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// A new engine on the pool's config that is not a worker, so one-off work cannot change a worker's build mid-scan.
    pub fn spare(&self) -> EngineHandle {
        EngineHandle::spawn(self.cfg.clone())
    }

    pub fn warm(&self) {}

    pub fn status(&self) -> PoolStatus {
        PoolStatus { size: self.size, spawned: self.size, ready: self.size }
    }

    pub fn sync(&self, _xml: &str) -> Result<()> {
        Ok(())
    }

    pub fn presync(&self, _xml: &str) -> Result<()> {
        Ok(())
    }

    pub fn eval_all(&self, _code: &str) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }

    pub fn call_all(&self, _method: &str, _params: Value) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }

    pub fn forget_sync(&self) {}

    pub fn trim(&self) {}

    pub fn shrink_if_idle(&self, _min_idle: Duration) -> usize {
        0
    }

    pub fn release(&self) -> usize {
        0
    }

    pub fn scatter(&self, _method: &str, chunks: Vec<Value>) -> Result<Vec<Value>> {
        self.scatter_with(_method, chunks, &|_| {})
    }

    pub fn scatter_with(
        &self,
        _method: &str,
        chunks: Vec<Value>,
        finished: &(dyn Fn(usize) + Sync),
    ) -> Result<Vec<Value>> {
        let n = chunks.len();
        for i in 0..n {
            finished(i);
        }
        Ok(vec![Value::Null; n])
    }
}

pub fn sync_from(_engine: &EngineHandle, _pool: &EnginePool) -> Result<()> {
    Ok(())
}

pub fn presync_from(_engine: &EngineHandle, _pool: &EnginePool) -> Result<()> {
    Ok(())
}

/// Multi-threaded Node Power scan powered directly by `pob2-core`'s native `power_report` sweep.
pub fn power_scan(
    engine: &EngineHandle,
    pool: &EnginePool,
    stat: Option<&str>,
    max_depth: Option<f64>,
) -> Result<Value> {
    power_scan_with(engine, pool, stat, max_depth, &|_, _| {}, &|_| {})
}

/// `power_scan` with progress and partial callbacks (invoked around the native Rust sweep).
pub fn power_scan_with(
    engine: &EngineHandle,
    pool: &EnginePool,
    stat: Option<&str>,
    max_depth: Option<f64>,
    progress: &(dyn Fn(usize, usize) + Sync),
    _partial: &(dyn Fn(&Value) + Sync),
) -> Result<Value> {
    progress(0, 1);
    let res = engine
        .call(
            "tree_power",
            json!({
                "stat": stat,
                "maxDepth": max_depth,
                "threads": pool.size(),
            }),
        )?
        .result;
    progress(1, 1);
    Ok(res)
}

/// Support gem DPS fill powered directly by `pob2-core`'s `upgrade` support sweep.
pub fn gem_dps_fill(engine: &EngineHandle, _pool: &EnginePool, group_index: u32) -> Result<Value> {
    let res = engine
        .call("gem_dps_candidates", json!({ "groupIndex": group_index }))?
        .result;
    Ok(res)
}

/// Unique jewel scan delegating to the main engine.
pub fn jewel_scan(engine: &EngineHandle, _pool: &EnginePool, params: Value) -> Result<Value> {
    Ok(engine.call("suggest_unique_jewels", params)?.result)
}

/// Greedy point planner over `pob2-core`'s native `power_report` sweep.
pub fn plan_points(
    engine: &EngineHandle,
    pool: &EnginePool,
    stat: &str,
    budget: u32,
) -> Result<Value> {
    let t0 = Instant::now();
    let scan = power_scan(engine, pool, Some(stat), Some(budget as f64))?;
    let label = scan.get("label").cloned().unwrap_or_else(|| json!(stat));
    let base = scan.get("base").cloned().unwrap_or(Value::Null);
    let report = scan
        .get("report")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut remaining = budget as i64;
    let mut picks = Vec::new();
    let mut total = 0.0;

    let mut candidates: Vec<&Value> = report
        .iter()
        .filter(|r| {
            r.get("allocated").and_then(Value::as_bool) != Some(true)
                && r.get("pathPower").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                && r.get("pathDist").and_then(Value::as_i64).unwrap_or(i64::MAX) >= 1
        })
        .collect();
    candidates.sort_by(|a, b| {
        let ra = a.get("pathPower").and_then(Value::as_f64).unwrap_or(0.0)
            / a.get("pathDist").and_then(Value::as_f64).unwrap_or(1.0).max(1.0);
        let rb = b.get("pathPower").and_then(Value::as_f64).unwrap_or(0.0)
            / b.get("pathDist").and_then(Value::as_f64).unwrap_or(1.0).max(1.0);
        rb.partial_cmp(&ra).unwrap_or(std::cmp::Ordering::Equal)
    });

    for row in candidates {
        let dist = row.get("pathDist").and_then(Value::as_i64).unwrap_or(0);
        if dist < 1 || dist > remaining {
            continue;
        }
        let id = row.get("id").and_then(Value::as_u64).unwrap_or(0);
        let gain = row.get("pathPower").and_then(Value::as_f64).unwrap_or(0.0);
        let path_val = engine
            .call("node_path", json!({ "id": id }))
            .ok()
            .and_then(|o| o.result.get("path").cloned())
            .unwrap_or_else(|| json!([id]));
        picks.push(json!({
            "id": id,
            "name": row.get("name").cloned().unwrap_or(Value::Null),
            "type": row.get("type").cloned().unwrap_or(Value::Null),
            "cost": dist,
            "gain": gain,
            "path": path_val,
        }));
        total += gain;
        remaining -= dist;
        if remaining <= 0 || picks.len() >= 12 {
            break;
        }
    }

    Ok(json!({
        "stat": stat,
        "label": label,
        "base": base,
        "budget": budget,
        "spent": budget as i64 - remaining,
        "total": total,
        "picks": picks,
        "ms": t0.elapsed().as_secs_f64() * 1000.0,
    }))
}
