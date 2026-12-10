# Acts million-run stress report

- Generated at (Unix seconds): 1796886580
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 3002.78s
- Measured throughput: 33.30 workflows/s
- Peak RSS: 0.68 GiB
- Min system available memory: 13.98 GiB
- Process CPU: peak 311.1% / sample mean 277.1%
- System CPU: peak 76.9% / sample mean 69.7%
- Max storage used: 0.51 GiB
- Peak process rows: 572 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 36.43 | 0.0000% | 2.74 |

**warmup start API latency (ms)**: p50 10.629 / p90 21.830 / p95 25.863 / p99 27.625 / p99.9 27.690 / max 27.690 / mean 12.390 / stddev 5.652
**warmup end-to-end latency (ms)**: p50 386.964 / p90 726.360 / p95 852.123 / p99 1042.929 / p99.9 1060.466 / max 1060.466 / mean 415.812 / stddev 227.730

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 33.30 | 0.0000% | 3002.78 |

**load-1/1-c16 start API latency (ms)**: p50 10.586 / p90 15.241 / p95 16.837 / p99 20.391 / p99.9 25.772 / max 35.312 / mean 10.999 / stddev 3.226
**load-1/1-c16 end-to-end latency (ms)**: p50 400.911 / p90 962.947 / p95 1143.201 / p99 1447.525 / p99.9 1771.166 / max 2135.132 / mean 480.414 / stddev 334.022

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 36.60 | 0.0000% | 2.73 |

**post-stress-smoke start API latency (ms)**: p50 10.199 / p90 24.214 / p95 28.690 / p99 30.841 / p99.9 31.667 / max 31.667 / mean 12.439 / stddev 6.726
**post-stress-smoke end-to-end latency (ms)**: p50 429.601 / p90 740.213 / p95 865.986 / p99 979.284 / p99.9 1099.943 / max 1099.943 / mean 423.994 / stddev 243.081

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
