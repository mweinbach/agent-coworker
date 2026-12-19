```ui
{
  "type": "card",
  "title": "Release checks passed",
  "subtitle": "Production API · Monday through Sunday",
  "accent": "success",
  "body": "The 95th percentile stayed below **250 ms** every day. Error rates were within budget and the team verified rollback."
}
```

```ui
{
  "type": "stats",
  "items": [
    {"label": "P95 latency", "value": "182 ms", "hint": "Down 40 ms since Monday"},
    {"label": "Error rate", "value": "0.04%", "hint": "0.1% budget"},
    {"label": "Test coverage", "value": "87%", "hint": "Up 2 points this week"}
  ]
}
```

```ui
{
  "type": "chart",
  "title": "API response time (P95)",
  "kind": "line",
  "unit": "ms",
  "labels": ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
  "series": [{"name": "P95 latency", "values": [222, 214, 226, 201, 198, 174, 182]}],
  "target": 250
}
```

```ui
{
  "type": "callout",
  "kind": "warning",
  "title": "One remaining check",
  "body": "Test how quickly the cache warms up after **failover** before rolling out to all regions."
}
```
