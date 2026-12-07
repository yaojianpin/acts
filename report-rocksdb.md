# Acts million-run stress report

- Generated at (Unix seconds): 1796621225
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 1626.74s
- Measured throughput: 61.47 workflows/s
- Peak RSS: 2.52 GiB
- Min system available memory: 11.89 GiB
- Process CPU: peak 364.1% / sample mean 312.3%
- System CPU: peak 89.7% / sample mean 77.1%
- Max storage used: 0.28 GiB
- Peak process rows: 1373 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.141s

## Test configuration

- Workload: workflow: init + variable while-loop + expression evaluation + two-way branch + finalize
- Host: linux / x86_64 (4 logical CPUs)
- Concurrency stages: [16]
- Warmup workflows: 100
- Steady-state soak: 0s
- Cleanup drain wait: 300s
- Scheduler workers: 4
- Store shards: 4
- Cache cap: 96
- Scheduler queue cap: 1024
- Store writer queue cap: 1024
- Metric sample interval: 1000ms (each status sample also waits for sysinfo's CPU delta window)
- Per-workflow wait timeout: 120s
- Engine version: 0.1.0
- Store backend: rocksdb (target/stress-results/rocksdb-baseline-store, 4 shards)
- Error-rate gate: 0.000%

Backend selected by --store; connection URLs are not copied into this report; closed-loop load; sampled peaks may understate instantaneous peaks. Run a release build on the target machine.

## Per-phase results

| Phase | Concurrency | Attempted | Completed | Errored | Terminated | Throughput/s | Error rate | Elapsed/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| warmup | 16 | 100 | 100 | 0 | 0 | 90.72 | 0.0000% | 1.10 |

**warmup start API latency (ms)**: p50 2.929 / p90 5.832 / p95 6.968 / p99 8.162 / p99.9 8.238 / max 8.238 / mean 3.527 / stddev 1.569
**warmup end-to-end latency (ms)**: p50 129.847 / p90 303.553 / p95 374.409 / p99 407.223 / p99.9 433.560 / max 433.560 / mean 164.042 / stddev 104.156

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 61.47 | 0.0000% | 1626.74 |

**load-1/1-c16 start API latency (ms)**: p50 4.505 / p90 8.469 / p95 9.390 / p99 11.158 / p99.9 14.524 / max 375.764 / mean 5.228 / stddev 2.530
**load-1/1-c16 end-to-end latency (ms)**: p50 206.114 / p90 536.686 / p95 670.063 / p99 927.612 / p99.9 1168.669 / max 1351.620 / mean 260.258 / stddev 200.996

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 48.59 | 0.0000% | 2.06 |

**post-stress-smoke start API latency (ms)**: p50 6.838 / p90 12.126 / p95 13.325 / p99 14.388 / p99.9 15.092 / max 15.092 / mean 7.397 / stddev 3.010
**post-stress-smoke end-to-end latency (ms)**: p50 277.810 / p90 562.653 / p95 652.181 / p99 761.523 / p99.9 805.775 / max 805.775 / mean 308.093 / stddev 176.452

## Metric definitions and limitations

- Each run's `input` varies 0–9, so the while-loop length and both branches are exercised.
- The report keeps status metrics only; it never copies `SystemStatus.config`, so credentials in configuration cannot leak into a report.
- start API latency: from the `proc:start` call until a durable run handle is returned.
- end-to-end latency: from submission until `RunHandle::wait` observes a terminal outcome, including queueing and execution.
- workflows/s: completed runs divided by the phase's wall-clock time; errored and terminated runs do not count.
- Percentiles use nearest-rank; stddev is the sample standard deviation.
- CPU/RSS/storage/process counts/background loop health come from the engine's `sys:status`; each CPU sample waits for sysinfo's minimum CPU delta window, so the actual sampling interval is at least `sample-ms` and the sampler itself adds some overhead. Peaks are sample points, not continuous peak values. Collection failures are counted and fail the PASS gate.
- This is a closed-loop load: each worker submits its next run only after the previous one finished; it is not a fixed-arrival-rate open-loop model.
- The backend is selected by `--store`: `sled` (default, `./data`), `memory`, `sqlite` (file in `--store-url` or `<output>/stress.sqlite`), or `postgres` (URL in `--store-url` or `DATABASE_URL`; never copied into this report). `sled` acknowledges before fsync and flushes in the background every 50ms, so a crash can lose that window (and the measured throughput excludes the final shutdown flush); SQLite/Postgres make each commit durable before it returns; `memory` isolates engine cost from storage cost.
- PASS means the measured target was submitted and every measured/soak/post-stress phase stayed under the error-rate gate, with no wait timeouts, a complete post-stress smoke run, healthy background loops and successful metric collection. A few failures under the gate are still reported. Use `--max-error-rate-pct 0` for strict zero-failure gating. PASS is not a performance SLO claim for every workload.

## Output files

- `report.json`: full structured report.
- `metrics.csv`: system resource and background health time series.
- `report.md`: this report.
- `trace.log`: tracing log for this run (controlled by `--log-level` / `ACTS_LOG`, default `info`; use `acts=debug,acts_example_stress=debug` for bottleneck analysis and `acts=trace` to see every operation's worker lane. Each `scheduler lane executing operation` line is one plan transition; count them per pid to measure transitions/workflow).
