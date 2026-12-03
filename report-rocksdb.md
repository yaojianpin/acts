# Acts million-run stress report

- Generated at (Unix seconds): 1796324079
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 3198.99s
- Measured throughput: 31.26 workflows/s
- Peak RSS: 2.74 GiB
- Min system available memory: 11.92 GiB
- Process CPU: peak 379.7% / sample mean 326.1%
- System CPU: peak 93.7% / sample mean 81.6%
- Max storage used: 0.30 GiB
- Peak process rows: 840 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.132s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 54.62 | 0.0000% | 1.83 |

**warmup start API latency (ms)**: p50 3.909 / p90 10.346 / p95 11.158 / p99 12.834 / p99.9 13.554 / max 13.554 / mean 4.953 / stddev 2.691
**warmup end-to-end latency (ms)**: p50 242.273 / p90 424.482 / p95 501.159 / p99 614.860 / p99.9 640.216 / max 640.216 / mean 272.778 / stddev 128.131

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 31.26 | 0.0000% | 3198.99 |

**load-1/1-c16 start API latency (ms)**: p50 5.841 / p90 12.724 / p95 14.799 / p99 18.646 / p99.9 24.330 / max 67.497 / mean 7.312 / stddev 3.622
**load-1/1-c16 end-to-end latency (ms)**: p50 416.241 / p90 1047.868 / p95 1268.524 / p99 1675.566 / p99.9 2079.095 / max 2557.048 / mean 511.798 / stddev 377.735

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 29.29 | 0.0000% | 3.41 |

**post-stress-smoke start API latency (ms)**: p50 8.109 / p90 18.095 / p95 19.394 / p99 20.277 / p99.9 20.282 / max 20.282 / mean 9.630 / stddev 4.907
**post-stress-smoke end-to-end latency (ms)**: p50 487.215 / p90 853.098 / p95 1018.354 / p99 1320.264 / p99.9 1345.449 / max 1345.449 / mean 511.413 / stddev 292.327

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
