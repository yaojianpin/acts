# Acts million-run stress report

- Generated at (Unix seconds): 1795962557
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2421.40s
- Measured throughput: 41.30 workflows/s
- Peak RSS: 1.22 GiB
- Min system available memory: 13.42 GiB
- Process CPU: peak 350.7% / sample mean 306.5%
- System CPU: peak 84.4% / sample mean 75.3%
- Max storage used: 1.27 GiB
- Peak process rows: 759 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 51.22 | 0.0000% | 1.95 |

**warmup start API latency (ms)**: p50 5.262 / p90 13.090 / p95 14.409 / p99 15.619 / p99.9 15.800 / max 15.800 / mean 6.500 / stddev 3.392
**warmup end-to-end latency (ms)**: p50 285.928 / p90 531.391 / p95 577.404 / p99 638.225 / p99.9 699.384 / max 699.384 / mean 297.840 / stddev 153.781

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 41.30 | 0.0000% | 2421.40 |

**load-1/1-c16 start API latency (ms)**: p50 5.745 / p90 7.883 / p95 8.619 / p99 10.363 / p99.9 32.812 / max 814.533 / mean 6.030 / stddev 4.870
**load-1/1-c16 end-to-end latency (ms)**: p50 324.905 / p90 777.378 / p95 920.549 / p99 1177.323 / p99.9 1381.798 / max 1664.296 / mean 387.406 / stddev 269.875

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 34.07 | 0.0000% | 2.94 |

**post-stress-smoke start API latency (ms)**: p50 6.555 / p90 17.121 / p95 19.464 / p99 21.765 / p99.9 22.350 / max 22.350 / mean 8.168 / stddev 4.743
**post-stress-smoke end-to-end latency (ms)**: p50 429.843 / p90 797.672 / p95 857.162 / p99 1013.779 / p99.9 1025.244 / max 1025.244 / mean 431.536 / stddev 266.378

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
