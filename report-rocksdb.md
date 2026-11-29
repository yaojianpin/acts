# Acts million-run stress report

- Generated at (Unix seconds): 1795963953
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 3598.44s
- Measured throughput: 27.79 workflows/s
- Peak RSS: 3.92 GiB
- Min system available memory: 10.78 GiB
- Process CPU: peak 369.6% / sample mean 320.1%
- System CPU: peak 92.6% / sample mean 80.4%
- Max storage used: 0.96 GiB
- Peak process rows: 16989 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 11857
- Residual aggregate documents: 221688
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.832s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 98.93 | 0.0000% | 1.01 |

**warmup start API latency (ms)**: p50 2.335 / p90 5.722 / p95 6.432 / p99 6.726 / p99.9 6.857 / max 6.857 / mean 2.950 / stddev 1.429
**warmup end-to-end latency (ms)**: p50 138.172 / p90 290.880 / p95 306.445 / p99 373.872 / p99.9 393.250 / max 393.250 / mean 153.105 / stddev 88.752

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 27.79 | 0.0000% | 3598.44 |

**load-1/1-c16 start API latency (ms)**: p50 5.252 / p90 19.759 / p95 24.392 / p99 34.266 / p99.9 47.081 / max 130.870 / mean 9.023 / stddev 7.525
**load-1/1-c16 end-to-end latency (ms)**: p50 427.476 / p90 1258.528 / p95 1576.620 / p99 2214.287 / p99.9 2927.538 / max 3754.391 / mean 575.668 / stddev 488.600

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 24.81 | 0.0000% | 4.03 |

**post-stress-smoke start API latency (ms)**: p50 4.230 / p90 30.870 / p95 35.206 / p99 37.409 / p99.9 38.254 / max 38.254 / mean 11.614 / stddev 11.588
**post-stress-smoke end-to-end latency (ms)**: p50 485.966 / p90 1166.095 / p95 1338.041 / p99 1516.483 / p99.9 1699.896 / max 1699.896 / mean 559.073 / stddev 428.523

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
