Here is an interactive rollout planner built directly with inline native GenUI blocks. Every control keeps its state as you toggle light and dark mode.

```ui
const [batch, setBatch] = useState(2)
const [canaryPct, setCanaryPct] = useState(25)
const [checks, setChecks] = useState([true, false, false])
const toggle = (i) => setChecks(checks.map((v, j) => (j === i ? !v : v)))
const done = checks.filter(Boolean).length

const barW = 420
const fillW = Math.round((barW * canaryPct) / 100)
const stablePct = 100 - canaryPct

<Stack gap="md">
  <Grid cols={3} gap="sm">
    <Stat label="Canary share" value={`${canaryPct}%`} hint={`${stablePct}% stable`} tone="accent" />
    <Stat label="Wave size" value={`${batch * 12}k`} hint={`${batch} regional batches`} />
    <Stat label="Checks complete" value={`${done} / ${checks.length}`} tone={done === checks.length ? "success" : "info"} />
  </Grid>

  <Grid cols={2} gap="md">
    <Card title="Canary rollout" subtitle="Progressive exposure with automatic rollback" badge="Recommended" accent="success">
      <Stack gap="sm">
        <Slider label="Traffic routed to v2.4" value={canaryPct} min={5} max={100} step={5} valueText={`${canaryPct}%`} onChange={setCanaryPct} />
        <Stepper label="Regional batches" value={batch} min={1} max={8} onChange={setBatch} />
        <svg viewBox="0 0 420 56" width={420} height={56} caption="Live split updates with your theme">
          <rect x="0" y="14" width={barW} height="18" rx="9" fill={theme.well} stroke={theme.border} strokeWidth="1" />
          <rect x="0" y="14" width={Math.max(18, fillW)} height="18" rx="9" fill={theme.accent} />
          <text x="0" y="49" fontSize="11" fill={theme.muted}>v2.4 canary ({canaryPct}%)</text>
          <text x="420" y="49" fontSize="11" textAnchor="end" fill={theme.muted}>v2.3 stable ({stablePct}%)</text>
        </svg>
      </Stack>
    </Card>

    <Card title="Launch checklist" subtitle="Early checks stay interactive mid-stream" accent="info">
      <Stack gap="sm">
        <Progress value={done} max={checks.length} label="Readiness" showValue />
        <Checkbox label="Verify synthetic checkout trace" checked={checks[0]} onChange={() => toggle(0)} />
        <Checkbox label="Confirm error budget above 99.9%" checked={checks[1]} onChange={() => toggle(1)} />
        <Checkbox label="Pin rollback image digest" checked={checks[2]} onChange={() => toggle(2)} />
        <Disclosure title="Rollback thresholds">
          <Stack gap="xs">
            <KeyValue label="5xx rate" value="> 0.5% for 2 min" tone="danger" />
            <KeyValue label="P95 latency" value="> 250 ms" tone="warning" />
          </Stack>
        </Disclosure>
      </Stack>
    </Card>
  </Grid>

  <Tabs defaultValue="diff">
    <Tab label="Release note diff" value="diff">
      <Diff
        before="Canary traffic starts at 10% for one region and promotes manually after 24 hours."
        after="Canary traffic starts at 25% across two regional batches and promotes automatically when SLOs hold for 2 hours."
      />
    </Tab>
    <Tab label="Latency trend" value="chart">
      <Chart
        title="Canary P95 latency"
        kind="line"
        unit="ms"
        labels={["T+0", "T+15m", "T+30m", "T+45m", "T+60m"]}
        series={[
          { name: "v2.4", values: [212, 198, 189, 184, 179] },
          { name: "v2.3", values: [218, 221, 215, 219, 214] },
        ]}
        target={250}
      />
    </Tab>
  </Tabs>

  <Chart
    title="Request volume by wave"
    kind="bar"
    unit="req/s"
    labels={["Mon", "Tue", "Wed", "Thu", "Fri"]}
    series={[
      { name: "Canary", values: [420, 680, 950, 1240, 1580] },
      { name: "Baseline", values: [3100, 2940, 2720, 2410, 2090] },
    ]}
  />

  <Button variant="primary" prompt={`Start the canary at ${canaryPct}% across ${batch} regional batches.`} send>Start canary at {canaryPct}%</Button>
</Stack>
```
