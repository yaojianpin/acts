# Acts million-run stress report

- Generated at (Unix seconds): 1796305579
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 904.85s
- Measured throughput: 110.52 workflows/s
- Peak RSS: 0.48 GiB
- Min system available memory: 14.23 GiB
- Process CPU: peak 379.5% / sample mean 264.9%
- System CPU: peak 95.1% / sample mean 67.5%
- Max storage used: 0.32 GiB
- Peak process rows: 3493 (active 18)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 291.19 | 0.0000% | 0.34 |

**warmup start API latency (ms)**: p50 0.455 / p90 0.616 / p95 0.793 / p99 1.288 / p99.9 1.350 / max 1.350 / mean 0.491 / stddev 0.161
**warmup end-to-end latency (ms)**: p50 46.340 / p90 88.946 / p95 98.107 / p99 125.083 / p99.9 127.597 / max 127.597 / mean 48.491 / stddev 26.419

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 110.52 | 0.0000% | 904.85 |

**load-1/1-c16 start API latency (ms)**: p50 0.770 / p90 3.218 / p95 5.379 / p99 8.120 / p99.9 36.038 / max 178.532 / mean 1.452 / stddev 2.798
**load-1/1-c16 end-to-end latency (ms)**: p50 92.797 / p90 333.893 / p95 469.679 / p99 785.784 / p99.9 1165.618 / max 1488.006 / mean 144.751 / stddev 157.784

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 80.04 | 0.0000% | 1.25 |

**post-stress-smoke start API latency (ms)**: p50 1.001 / p90 3.470 / p95 3.661 / p99 4.057 / p99.9 24.041 / max 24.041 / mean 1.833 / stddev 2.502
**post-stress-smoke end-to-end latency (ms)**: p50 179.573 / p90 355.980 / p95 397.653 / p99 433.265 / p99.9 436.336 / max 436.336 / mean 185.740 / stddev 113.649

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
