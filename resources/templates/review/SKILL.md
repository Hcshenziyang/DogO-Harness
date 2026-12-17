---
description: 两位独立助手交叉审查
---

综合两位助手的核查结果，按影响列出问题，并说明哪些结论仍需确认。
```dogo-workflow
{"tasks":[
  {"temporary":{"role":"需求核对"},"task":"对照用户要求和验收条件，说明已满足的要求、遗漏项和判断依据","read_only":true},
  {"temporary":{"role":"风险复核"},"task":"检查关键假设和边界条件，说明可能的失败场景、影响和验证方法","read_only":true,"parallel":true}
]}
```
