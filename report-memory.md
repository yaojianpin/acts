# Acts million-run stress report

- Generated at (Unix seconds): 1796222979
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 1010.72s
- Measured throughput: 98.94 workflows/s
- Peak RSS: 0.36 GiB
- Min system available memory: 14.35 GiB
- Process CPU: peak 385.2% / sample mean 283.6%
- System CPU: peak 96.4% / sample mean 72.3%
- Max storage used: 0.23 GiB
- Peak process rows: 2439 (active 17)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 204.02 | 0.0000% | 0.49 |

**warmup start API latency (ms)**: p50 0.617 / p90 0.986 / p95 1.871 / p99 3.172 / p99.9 3.674 / max 3.674 / mean 0.766 / stddev 0.515
**warmup end-to-end latency (ms)**: p50 68.508 / p90 121.852 / p95 136.780 / p99 163.230 / p99.9 170.978 / max 170.978 / mean 73.052 / stddev 39.609

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 98.94 | 0.0000% | 1010.72 |

**load-1/1-c16 start API latency (ms)**: p50 0.888 / p90 2.925 / p95 4.861 / p99 7.411 / p99.9 40.635 / max 133.698 / mean 1.495 / stddev 2.710
**load-1/1-c16 end-to-end latency (ms)**: p50 113.623 / p90 351.450 / p95 482.911 / p99 784.176 / p99.9 1158.289 / max 1701.930 / mean 161.681 / stddev 158.532

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 56.23 | 0.0000% | 1.78 |

**post-stress-smoke start API latency (ms)**: p50 1.320 / p90 4.957 / p95 5.386 / p99 6.428 / p99.9 17.328 / max 17.328 / mean 2.408 / stddev 2.258
**post-stress-smoke end-to-end latency (ms)**: p50 224.195 / p90 470.379 / p95 589.881 / p99 698.133 / p99.9 855.022 / max 855.022 / mean 258.514 / stddev 164.583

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
