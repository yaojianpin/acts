# Acts million-run stress report

- Generated at (Unix seconds): 1796307254
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2529.01s
- Measured throughput: 39.54 workflows/s
- Peak RSS: 2.71 GiB
- Min system available memory: 11.89 GiB
- Process CPU: peak 353.2% / sample mean 309.0%
- System CPU: peak 90.9% / sample mean 76.4%
- Max storage used: 0.29 GiB
- Peak process rows: 1067 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.531s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 73.63 | 0.0000% | 1.36 |

**warmup start API latency (ms)**: p50 2.885 / p90 6.593 / p95 8.058 / p99 8.715 / p99.9 8.762 / max 8.762 / mean 3.600 / stddev 1.782
**warmup end-to-end latency (ms)**: p50 181.828 / p90 343.266 / p95 359.886 / p99 414.780 / p99.9 500.751 / max 500.751 / mean 199.817 / stddev 95.497

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 39.54 | 0.0000% | 2529.01 |

**load-1/1-c16 start API latency (ms)**: p50 4.767 / p90 10.051 / p95 11.581 / p99 14.302 / p99.9 17.858 / max 835.974 / mean 5.859 / stddev 3.796
**load-1/1-c16 end-to-end latency (ms)**: p50 327.817 / p90 834.261 / p95 1008.974 / p99 1321.883 / p99.9 1638.018 / max 1956.565 / mean 404.616 / stddev 299.678

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 33.65 | 0.0000% | 2.97 |

**post-stress-smoke start API latency (ms)**: p50 6.833 / p90 13.722 / p95 14.668 / p99 15.665 / p99.9 16.969 / max 16.969 / mean 8.002 / stddev 3.795
**post-stress-smoke end-to-end latency (ms)**: p50 329.014 / p90 937.368 / p95 1158.907 / p99 1316.266 / p99.9 1322.822 / max 1322.822 / mean 442.050 / stddev 324.409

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
