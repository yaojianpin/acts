# Acts million-run stress report

- Generated at (Unix seconds): 1797462983
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 756.86s
- Measured throughput: 132.12 workflows/s
- Peak RSS: 0.28 GiB
- Min system available memory: 14.43 GiB
- Process CPU: peak 381.2% / sample mean 307.3%
- System CPU: peak 96.5% / sample mean 78.5%
- Max storage used: 0.17 GiB
- Peak process rows: 2430 (active 17)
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
- Store shards: 1
- Cache cap: 96
- Scheduler queue cap: 1024
- Store writer queue cap: 1024
- Metric sample interval: 1000ms (each status sample also waits for sysinfo's CPU delta window)
- Per-workflow wait timeout: 120s
- Engine version: 0.1.0
- Store backend: memory
- Error-rate gate: 0.000%

Backend selected by --store; connection URLs are not copied into this report; closed-loop load; sampled peaks may understate instantaneous peaks. Run a release build on the target machine.

## Per-phase results

| Phase | Concurrency | Attempted | Completed | Errored | Terminated | Throughput/s | Error rate | Elapsed/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| warmup | 16 | 100 | 100 | 0 | 0 | 219.57 | 0.0000% | 0.46 |

**warmup start API latency (ms)**: p50 0.596 / p90 1.116 / p95 1.986 / p99 3.248 / p99.9 3.812 / max 3.812 / mean 0.779 / stddev 0.572
**warmup end-to-end latency (ms)**: p50 67.043 / p90 111.111 / p95 119.782 / p99 146.424 / p99.9 147.673 / max 147.673 / mean 68.000 / stddev 32.330

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 132.12 | 0.0000% | 756.86 |

**load-1/1-c16 start API latency (ms)**: p50 0.784 / p90 1.744 / p95 2.497 / p99 4.171 / p99.9 41.254 / max 309.339 / mean 1.144 / stddev 2.900
**load-1/1-c16 end-to-end latency (ms)**: p50 92.167 / p90 251.074 / p95 323.733 / p99 520.792 / p99.9 759.159 / max 1347.309 / mean 121.086 / stddev 105.998

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 137.56 | 0.0000% | 0.73 |

**post-stress-smoke start API latency (ms)**: p50 0.858 / p90 1.260 / p95 1.441 / p99 2.042 / p99.9 2.710 / max 2.710 / mean 0.929 / stddev 0.333
**post-stress-smoke end-to-end latency (ms)**: p50 91.398 / p90 216.713 / p95 236.996 / p99 263.239 / p99.9 268.410 / max 268.410 / mean 106.943 / stddev 66.406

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
