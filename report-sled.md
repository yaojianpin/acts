# Acts million-run stress report

- Generated at (Unix seconds): 1798062903
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2342.43s
- Measured throughput: 42.69 workflows/s
- Peak RSS: 0.69 GiB
- Min system available memory: 13.98 GiB
- Process CPU: peak 345.2% / sample mean 312.2%
- System CPU: peak 87.3% / sample mean 79.7%
- Max storage used: 0.71 GiB
- Peak process rows: 708 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.000s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 47.01 | 0.0000% | 2.13 |

**warmup start API latency (ms)**: p50 8.090 / p90 25.023 / p95 26.518 / p99 29.697 / p99.9 30.920 / max 30.920 / mean 10.717 / stddev 6.923
**warmup end-to-end latency (ms)**: p50 260.749 / p90 603.535 / p95 665.562 / p99 776.798 / p99.9 852.353 / max 852.353 / mean 318.490 / stddev 190.250

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 42.69 | 0.0000% | 2342.43 |

**load-1/1-c16 start API latency (ms)**: p50 8.172 / p90 11.043 / p95 11.959 / p99 13.891 / p99.9 16.784 / max 390.689 / mean 8.369 / stddev 2.438
**load-1/1-c16 end-to-end latency (ms)**: p50 310.236 / p90 757.111 / p95 900.802 / p99 1135.634 / p99.9 1362.860 / max 1541.516 / mean 374.752 / stddev 262.447

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 41.42 | 0.0000% | 2.41 |

**post-stress-smoke start API latency (ms)**: p50 9.849 / p90 19.862 / p95 21.146 / p99 26.558 / p99.9 27.448 / max 27.448 / mean 11.287 / stddev 4.919
**post-stress-smoke end-to-end latency (ms)**: p50 333.450 / p90 583.078 / p95 664.898 / p99 860.555 / p99.9 916.257 / max 916.257 / mean 362.166 / stddev 177.402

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
