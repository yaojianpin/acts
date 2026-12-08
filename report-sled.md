# Acts million-run stress report

- Generated at (Unix seconds): 1796708330
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2387.53s
- Measured throughput: 41.88 workflows/s
- Peak RSS: 0.69 GiB
- Min system available memory: 13.97 GiB
- Process CPU: peak 351.4% / sample mean 313.3%
- System CPU: peak 87.0% / sample mean 79.8%
- Max storage used: 0.72 GiB
- Peak process rows: 683 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 43.48 | 0.0000% | 2.30 |

**warmup start API latency (ms)**: p50 8.653 / p90 21.595 / p95 25.169 / p99 31.078 / p99.9 32.379 / max 32.379 / mean 11.077 / stddev 6.215
**warmup end-to-end latency (ms)**: p50 304.107 / p90 650.985 / p95 770.845 / p99 890.306 / p99.9 896.396 / max 896.396 / mean 347.061 / stddev 197.774

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 41.88 | 0.0000% | 2387.53 |

**load-1/1-c16 start API latency (ms)**: p50 8.336 / p90 11.255 / p95 12.211 / p99 14.230 / p99.9 17.582 / max 428.240 / mean 8.546 / stddev 2.611
**load-1/1-c16 end-to-end latency (ms)**: p50 319.029 / p90 766.318 / p95 905.734 / p99 1161.013 / p99.9 1420.967 / max 1687.775 / mean 381.976 / stddev 265.501

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 37.24 | 0.0000% | 2.69 |

**post-stress-smoke start API latency (ms)**: p50 9.737 / p90 22.708 / p95 27.567 / p99 30.042 / p99.9 31.138 / max 31.138 / mean 11.518 / stddev 6.201
**post-stress-smoke end-to-end latency (ms)**: p50 319.070 / p90 854.680 / p95 973.835 / p99 1186.629 / p99.9 1195.882 / max 1195.882 / mean 404.405 / stddev 293.572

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
