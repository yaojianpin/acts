# Acts million-run stress report

- Generated at (Unix seconds): 1797464186
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 1738.48s
- Measured throughput: 57.52 workflows/s
- Peak RSS: 2.26 GiB
- Min system available memory: 12.43 GiB
- Process CPU: peak 362.7% / sample mean 315.7%
- System CPU: peak 88.8% / sample mean 78.9%
- Max storage used: 0.29 GiB
- Peak process rows: 1383 (active 17)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.490s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 90.50 | 0.0000% | 1.10 |

**warmup start API latency (ms)**: p50 3.285 / p90 6.941 / p95 7.474 / p99 8.619 / p99.9 9.652 / max 9.652 / mean 3.905 / stddev 1.708
**warmup end-to-end latency (ms)**: p50 142.098 / p90 343.693 / p95 389.569 / p99 424.630 / p99.9 442.378 / max 442.378 / mean 166.534 / stddev 109.704

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 57.52 | 0.0000% | 1738.48 |

**load-1/1-c16 start API latency (ms)**: p50 5.014 / p90 9.700 / p95 10.784 / p99 13.064 / p99.9 17.137 / max 418.005 / mean 5.914 / stddev 3.050
**load-1/1-c16 end-to-end latency (ms)**: p50 216.171 / p90 588.359 / p95 734.098 / p99 1000.575 / p99.9 1253.361 / max 1570.277 / mean 278.141 / stddev 220.165

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 54.74 | 0.0000% | 1.83 |

**post-stress-smoke start API latency (ms)**: p50 7.347 / p90 10.360 / p95 11.098 / p99 12.778 / p99.9 13.003 / max 13.003 / mean 7.117 / stddev 2.568
**post-stress-smoke end-to-end latency (ms)**: p50 219.794 / p90 561.757 / p95 663.690 / p99 713.224 / p99.9 755.887 / max 755.887 / mean 273.806 / stddev 176.268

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
