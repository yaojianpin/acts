# Acts million-run stress report

- Generated at (Unix seconds): 1796594099
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 1461.07s
- Measured throughput: 68.44 workflows/s
- Peak RSS: 2.30 GiB
- Min system available memory: 12.40 GiB
- Process CPU: peak 348.1% / sample mean 305.5%
- System CPU: peak 85.9% / sample mean 76.1%
- Max storage used: 0.32 GiB
- Peak process rows: 1645 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.613s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 105.10 | 0.0000% | 0.95 |

**warmup start API latency (ms)**: p50 2.743 / p90 5.596 / p95 6.144 / p99 6.878 / p99.9 6.994 / max 6.994 / mean 3.242 / stddev 1.318
**warmup end-to-end latency (ms)**: p50 93.972 / p90 321.141 / p95 361.048 / p99 392.350 / p99.9 412.467 / max 412.467 / mean 139.814 / stddev 106.902

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 68.44 | 0.0000% | 1461.07 |

**load-1/1-c16 start API latency (ms)**: p50 4.243 / p90 8.643 / p95 9.641 / p99 11.733 / p99.9 16.042 / max 102.040 / mean 5.087 / stddev 2.508
**load-1/1-c16 end-to-end latency (ms)**: p50 180.216 / p90 494.904 / p95 614.534 / p99 852.507 / p99.9 1058.827 / max 1443.470 / mean 233.752 / stddev 186.563

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 57.78 | 0.0000% | 1.73 |

**post-stress-smoke start API latency (ms)**: p50 6.304 / p90 8.750 / p95 9.354 / p99 9.723 / p99.9 9.919 / max 9.919 / mean 6.203 / stddev 2.071
**post-stress-smoke end-to-end latency (ms)**: p50 204.212 / p90 544.689 / p95 682.200 / p99 822.529 / p99.9 843.638 / max 843.638 / mean 261.843 / stddev 201.537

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
