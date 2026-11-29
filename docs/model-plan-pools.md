# 多个 API 套餐共用一个模型入口

团队有同一供应商的多份独立 API 额度时，成员只需选一次供应商和模型。服务器优先使用排在最前面的可用套餐。供应商明确表示该套餐额度已用尽时，服务器换用下一份套餐的密钥，向同一地址重发同一个模型请求。几把密钥如果共用同一个余额，能花的仍然只有这笔余额。

## 配置两份 DeepSeek 额度

1. 把两份团队套餐的密钥分别放进 `om-server` 的进程环境变量 `TEAM_DEEPSEEK_A_KEY` 和 `TEAM_DEEPSEEK_B_KEY`。每份套餐都要能调用成员所选的模型。
2. 将下面的 JSON 保存为 `/etc/openmirasim/model-plan-pools.json`。最外层的 `deepseek` 是成员共用的供应商入口。`plans` 按优先顺序排列，每份套餐用 `id` 命名，`key_env` 填对应的环境变量名。
3. 在同一服务的启动环境中设置 `OM_MODEL_PLAN_POOLS_FILE=/etc/openmirasim/model-plan-pools.json`，然后启动或重启 `om-server`。如果原来已有同名的单密钥入口，新配置会接管它。代理会自动启用。

```json
{
  "deepseek": {
    "kind": "open_ai",
    "upstream": "https://api.deepseek.com",
    "retry_after_seconds": 3600,
    "quota_errors": [{ "status": 402 }],
    "plans": [
      { "id": "team-a", "key_env": "TEAM_DEEPSEEK_A_KEY" },
      { "id": "team-b", "key_env": "TEAM_DEEPSEEK_B_KEY" }
    ]
  }
}
```

`upstream` 是所有套餐共用的供应商 API 地址。`kind` 可选 `open_ai` 或 `anthropic`，默认分别用 `bearer` 或 `x_api_key` 发送上游密钥。需要覆盖默认值时可设置 `auth`。`agent_base_url_env` 和 `agent_key_env` 可指定智能体从哪两个变量读取本地代理地址和会话通行证。上例默认使用 `DEEPSEEK_BASE_URL` 和 `DEEPSEEK_API_KEY`。

## 何时切换套餐

DeepSeek 把 HTTP 402 定义为余额用尽，所以上例仅凭这个状态就能切换。它把 HTTP 429 定义为请求过快或并发超限，遇到这种情况会把错误返回给调用方。[DeepSeek 官方错误码](https://api-docs.deepseek.com/quick_start/error_codes/)

对需要查看错误正文的供应商，在 `quota_errors` 的规则里填 `status` 和 `matches`。每个匹配项用 `pointer` 指向 JSON 字段，例如 `/error/code`，再用 `equals` 匹配完整字符串或整数，或用 `ends_with` 匹配明确的字符串后缀。同一条规则中的条件须全部满足，多条规则命中任意一条即可。HTTP 400、403、429 都要求正文匹配。若上游还提供 `x-router-failure`，它必须标明 `quota; scope=account` 才允许切换。共享额度故障、普通限速、连接失败和已经开始输出的流都会结束本次尝试。

用尽的套餐会暂时跳过。上游可用 `Retry-After` 给出等待秒数或 HTTP 日期，也可用 `retry-after-ms` 给出毫秒数。两者都有效时取较长时间，缺少提示时使用 `retry_after_seconds`。等待结束后，该套餐按原顺序重新参与选择。所有套餐都在等待时，本地代理返回 HTTP 429，并用 `Retry-After` 告知最早可重试的秒数。等待状态保存在当前服务进程内。

## 支持的调用和记账

套餐池支持 OpenAI 兼容的 `POST /chat/completions` 和 `POST /responses`，以及 Anthropic 的 `POST /messages`。也允许查询模型 `GET /models` 和 Anthropic 的 `POST /messages/count_tokens`。这些路径可带 `/v1` 前缀，实际可用接口取决于供应商。

把对话历史和材料随请求发全，让两份套餐都能接受同一份输入。引用供应商账户内保存的消息、会话、提示模板、文件、向量库或计算容器时，代理会返回 HTTP 400。Responses 使用前台模式。启用共享模型额度后，一次获准的计费请求只预留一次额度、记一笔调用，尝试多份套餐也沿用同一笔。全部套餐用尽时会退回预留额度。[OpenAI Responses 接口](https://developers.openai.com/api/reference/resources/responses/methods/create) · [共享模型额度](shared-model-credits.md)

在 Linux 或 Windows 的 WSL 中，从仓库根目录运行本地模拟测试。测试会启动 `om-server`，使用两份模拟套餐走成员会话入口。

```bash
cargo test -p om-server --test model_plan_pools
```

## Mirasim 的参考依据

核对的安装文件为 Windows 桌面版 `0.0.850.0` 的 `resources/server-main.cjs`，SHA-256 为 `7b5da1013a048f91627c37992f5b2911e98c660249cc4b32a9a23883f522ae63`。桌面端使用统一的模型中转地址，按轮记录调用收据。`yX` 结合错误内容、`x-router-failure` 中的账户范围、额度窗口或重置线索区分账户额度与共享限额。`e1` 读取 `Retry-After`，`GMa` 从 `x-mirasim-payer` 读取付款方。远端是否轮换供应商密钥、怎样选下一把，仍需服务端证据。本文的套餐顺序和切换规则由 OpenMirasim 实现。
