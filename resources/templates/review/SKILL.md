---
description: 两位独立助手交叉审查
---

请综合两位助手的证据，指出仍需确认的问题。
```dogo-workflow
{"tasks":[
  {"temporary":{"role":"内容审查"},"task":"核对事实、因果和反例","read_only":true},
  {"temporary":{"role":"表达审查"},"task":"检查语气与可读性","read_only":true,"parallel":true}
]}
```
