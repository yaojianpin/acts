# Acts million-run stress report

- Generated at (Unix seconds): 1795960924
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 837.83s
- Measured throughput: 119.36 workflows/s
- Peak RSS: 0.35 GiB
- Min system available memory: 14.08 GiB
- Process CPU: peak 385.0% / sample mean 313.0%
- System CPU: peak 96.4% / sample mean 78.9%
- Max storage used: 0.23 GiB
- Peak process rows: 2448 (active 17)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 209.87 | 0.0000% | 0.48 |

**warmup start API latency (ms)**: p50 0.573 / p90 0.909 / p95 1.648 / p99 2.617 / p99.9 9.611 / max 9.611 / mean 0.782 / stddev 0.959
**warmup end-to-end latency (ms)**: p50 65.761 / p90 118.070 / p95 146.694 / p99 179.916 / p99.9 186.139 / max 186.139 / mean 71.114 / stddev 38.205

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 119.36 | 0.0000% | 837.83 |

**load-1/1-c16 start API latency (ms)**: p50 0.819 / p90 1.824 / p95 2.482 / p99 3.424 / p99.9 33.897 / max 183.125 / mean 1.144 / stddev 2.112
**load-1/1-c16 end-to-end latency (ms)**: p50 104.260 / p90 279.964 / p95 350.881 / p99 508.049 / p99.9 685.535 / max 1011.625 / mean 134.040 / stddev 109.094

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 132.38 | 0.0000% | 0.76 |

**post-stress-smoke start API latency (ms)**: p50 0.749 / p90 1.043 / p95 1.129 / p99 1.441 / p99.9 2.023 / max 2.023 / mean 0.811 / stddev 0.204
**post-stress-smoke end-to-end latency (ms)**: p50 71.481 / p90 242.570 / p95 311.426 / p99 347.487 / p99.9 352.209 / max 352.209 / mean 109.431 / stddev 95.604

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
