# Acts million-run stress report

- Generated at (Unix seconds): 1796137504
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 3049.10s
- Measured throughput: 32.80 workflows/s
- Peak RSS: 1.11 GiB
- Min system available memory: 13.51 GiB
- Process CPU: peak 345.2% / sample mean 313.0%
- System CPU: peak 87.3% / sample mean 79.5%
- Max storage used: 0.94 GiB
- Peak process rows: 579 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.001s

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
- Store backend: sled (target/stress-results/sled-baseline-store, 4 shards, 50ms flush)
- Error-rate gate: 0.000%

Backend selected by --store; connection URLs are not copied into this report; closed-loop load; sampled peaks may understate instantaneous peaks. Run a release build on the target machine.

## Per-phase results

| Phase | Concurrency | Attempted | Completed | Errored | Terminated | Throughput/s | Error rate | Elapsed/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| warmup | 16 | 100 | 100 | 0 | 0 | 32.70 | 0.0000% | 3.06 |

**warmup start API latency (ms)**: p50 7.616 / p90 17.406 / p95 20.536 / p99 25.563 / p99.9 29.208 / max 29.208 / mean 9.392 / stddev 5.219
**warmup end-to-end latency (ms)**: p50 448.430 / p90 722.043 / p95 876.473 / p99 994.321 / p99.9 1001.238 / max 1001.238 / mean 460.155 / stddev 217.270

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 32.80 | 0.0000% | 3049.10 |

**load-1/1-c16 start API latency (ms)**: p50 7.096 / p90 9.537 / p95 10.358 / p99 12.174 / p99.9 15.388 / max 384.096 / mean 7.296 / stddev 2.110
**load-1/1-c16 end-to-end latency (ms)**: p50 408.947 / p90 983.787 / p95 1160.662 / p99 1458.959 / p99.9 1708.580 / max 2115.067 / mean 487.815 / stddev 338.924

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 31.41 | 0.0000% | 3.18 |

**post-stress-smoke start API latency (ms)**: p50 7.893 / p90 22.113 / p95 23.461 / p99 25.275 / p99.9 25.623 / max 25.623 / mean 10.284 / stddev 5.660
**post-stress-smoke end-to-end latency (ms)**: p50 384.469 / p90 964.496 / p95 1161.927 / p99 1405.215 / p99.9 1481.151 / max 1481.151 / mean 479.838 / stddev 321.954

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
