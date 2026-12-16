# Acts million-run stress report

- Generated at (Unix seconds): 1797464015
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 1810.25s
- Measured throughput: 55.24 workflows/s
- Peak RSS: 0.79 GiB
- Min system available memory: 13.91 GiB
- Process CPU: peak 347.4% / sample mean 310.6%
- System CPU: peak 84.2% / sample mean 76.7%
- Max storage used: 0.93 GiB
- Peak process rows: 920 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 62.00 | 0.0000% | 1.61 |

**warmup start API latency (ms)**: p50 6.248 / p90 18.686 / p95 22.922 / p99 25.955 / p99.9 26.587 / max 26.587 / mean 8.437 / stddev 5.618
**warmup end-to-end latency (ms)**: p50 238.019 / p90 398.410 / p95 445.145 / p99 469.630 / p99.9 472.885 / max 472.885 / mean 246.129 / stddev 113.241

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 55.24 | 0.0000% | 1810.25 |

**load-1/1-c16 start API latency (ms)**: p50 6.382 / p90 8.791 / p95 9.563 / p99 11.277 / p99.9 17.964 / max 244.435 / mean 6.589 / stddev 2.559
**load-1/1-c16 end-to-end latency (ms)**: p50 239.579 / p90 583.829 / p95 695.915 / p99 895.394 / p99.9 1090.523 / max 1231.395 / mean 289.622 / stddev 204.258

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 60.58 | 0.0000% | 1.65 |

**post-stress-smoke start API latency (ms)**: p50 5.999 / p90 16.116 / p95 17.656 / p99 19.897 / p99.9 20.231 / max 20.231 / mean 7.557 / stddev 4.306
**post-stress-smoke end-to-end latency (ms)**: p50 224.474 / p90 412.339 / p95 446.191 / p99 565.781 / p99.9 615.336 / max 615.336 / mean 247.435 / stddev 116.878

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
