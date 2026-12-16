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

[## visualization 8e9a538ea7b615960306c7d8f5cda2afc8d0f1ac67077611eb8f584fe6be5878]

```ui
{
  "type": "callout",
  "kind": "warning",
  "title": "One remaining check",
  "body": "Test how quickly the cache warms up after **failover** before rolling out to all regions."
}
```
