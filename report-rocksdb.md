# Acts million-run stress report

- Generated at (Unix seconds): 1798642581
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2427.60s
- Measured throughput: 41.19 workflows/s
- Peak RSS: 2.42 GiB
- Min system available memory: 12.20 GiB
- Process CPU: peak 352.6% / sample mean 303.6%
- System CPU: peak 85.5% / sample mean 75.1%
- Max storage used: 0.27 GiB
- Peak process rows: 910 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.426s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 56.80 | 0.0000% | 1.76 |

**warmup start API latency (ms)**: p50 5.281 / p90 10.988 / p95 12.392 / p99 13.110 / p99.9 13.749 / max 13.749 / mean 6.388 / stddev 2.642
**warmup end-to-end latency (ms)**: p50 201.417 / p90 559.521 / p95 716.416 / p99 827.532 / p99.9 859.126 / max 859.126 / mean 259.310 / stddev 204.563

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 41.19 | 0.0000% | 2427.60 |

**load-1/1-c16 start API latency (ms)**: p50 7.798 / p90 14.123 / p95 15.500 / p99 18.759 / p99.9 24.660 / max 371.338 / mean 9.080 / stddev 3.692
**load-1/1-c16 end-to-end latency (ms)**: p50 305.566 / p90 803.033 / p95 993.475 / p99 1394.732 / p99.9 1751.470 / max 2161.106 / mean 388.396 / stddev 300.885

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 37.62 | 0.0000% | 2.66 |

**post-stress-smoke start API latency (ms)**: p50 10.919 / p90 14.972 / p95 15.889 / p99 17.371 / p99.9 19.527 / max 19.527 / mean 10.656 / stddev 3.249
**post-stress-smoke end-to-end latency (ms)**: p50 316.795 / p90 724.228 / p95 870.284 / p99 1070.685 / p99.9 1119.261 / max 1119.261 / mean 386.383 / stddev 264.537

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
