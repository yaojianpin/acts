# Acts million-run stress report

- Generated at (Unix seconds): 1798469742
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2448.18s
- Measured throughput: 40.85 workflows/s
- Peak RSS: 0.71 GiB
- Min system available memory: 13.94 GiB
- Process CPU: peak 352.0% / sample mean 313.1%
- System CPU: peak 85.7% / sample mean 79.6%
- Max storage used: 0.60 GiB
- Peak process rows: 656 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 41.64 | 0.0000% | 2.40 |

**warmup start API latency (ms)**: p50 9.710 / p90 23.537 / p95 26.124 / p99 28.306 / p99.9 29.008 / max 29.008 / mean 12.104 / stddev 5.886
**warmup end-to-end latency (ms)**: p50 336.929 / p90 641.980 / p95 697.837 / p99 766.660 / p99.9 887.085 / max 887.085 / mean 358.739 / stddev 206.286

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 40.85 | 0.0000% | 2448.18 |

**load-1/1-c16 start API latency (ms)**: p50 9.767 / p90 13.092 / p95 14.166 / p99 16.368 / p99.9 19.644 / max 199.806 / mean 10.014 / stddev 2.476
**load-1/1-c16 end-to-end latency (ms)**: p50 327.910 / p90 785.365 / p95 928.449 / p99 1166.005 / p99.9 1402.531 / max 1586.164 / mean 391.676 / stddev 270.752

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 41.95 | 0.0000% | 2.38 |

**post-stress-smoke start API latency (ms)**: p50 10.108 / p90 22.121 / p95 25.050 / p99 26.936 / p99.9 29.530 / max 29.530 / mean 11.892 / stddev 5.322
**post-stress-smoke end-to-end latency (ms)**: p50 258.956 / p90 716.553 / p95 866.896 / p99 1085.632 / p99.9 1145.749 / max 1145.749 / mean 349.983 / stddev 256.249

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
