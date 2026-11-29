# 共享模型额度

## Mirasim 怎么让一组成员一起使用额度

模型有三种费用来源。个人登录的订阅由登录人使用。共享 API 密钥由供应商向密钥持有人结算，成员只看到可用模型。Mirasim 平台模型则使用统一计价的个人或空间余额，套餐赠送、Token 包和转入空间的额度可以按各自到期日使用。空间所有者或管理员可以设共享余额、固定均分、定期均分或单人上限。成员选择空间额度时，空间余额或个人份额不足会按平台规则转用该成员的个人额度。 [成员与协作](https://mirasim.ai/docs/zh/team) · [用量与成本](https://mirasim.ai/docs/zh/usage)

在 Windows 安装版本 `0.0.850.0` 的 `resources/server-main.cjs` 中，空间额度查询、分配设置和转入操作调用远端的空间额度接口。转入请求携带稳定的流水编号，方便同一操作重试。共享 API 密钥配置包含凭据引用和共享标记。平台模型请求发往 Mirasim 的模型中转服务，桌面端用调用编号关联用量，读取返回的付款方，区分空间和个人。用于复查的符号有 `getSpaceCredit`、`setSpaceCreditCaps`、`transferToSpace`、`x-mirasim-payer`。该文件的 SHA-256 为 `7b5da1013a048f91627c37992f5b2911e98c660249cc4b32a9a23883f522ae63`。

安装包能确认客户端怎样发起和记录这些操作。远端账本的数据库、供应商采购来源和调度策略仍缺少服务端证据。

## OpenMirasim 的实现

空间所有者按批次登记本团队可用的额度。每批次有可重试的流水编号和可选到期日。多个已接入的供应商可以扣同一空间余额，先动用最早到期的额度。新模型调用由中心服务器核对本轮实际发起人的成员身份、累计上限和空间余额，再在同一笔数据库事务中预留额度。上游密钥留在服务器，智能体只持有自己的会话通行证。

模型返回用量后，服务端按配置中的输入、输出和缓存单价扣除额度，多预留的部分回到原批次并沿用原到期日。上游明确拒绝时释放预留。流中断或供应商缺少可确认用量时记为 `unverified`，保留预留额。服务端意外停机留下的 `held` 记录继续占用额度。实际费用高于预留时会补扣，未覆盖部分记为欠额，暂停新调用，后续入账或未到期退回额先补欠额。成员上限管控新调用的预留，实际用量偏高时，账本仍会记录完整费用。

成员通过同一会话轮流发起请求时，账目跟随发起人。排队提示开始执行时，沿用原先记录的发起人。另一成员在运行中发送引导时，走现有的中断后排队流程，并用自己的身份开启下一轮。同一轮里从智能体进程发出的模型请求都归该轮发起人。用终端直接请求模型时，共享线路需要有活动的成员轮次。

当前交付包含自托管账本、手动登记批次、成员自定义上限和服务端查询接口。额度单位由部署者定义。供应商按原 API 密钥结算，实际价格、额外工具收费和合同上限由供应商管理。

同一供应商的多份上游套餐可配置到一个模型入口，并在上游额度用尽时切换。[模型套餐池配置](model-plan-pools.md)

## 启用

1. 在 `om-server` 的进程环境中配置团队授权使用的供应商密钥。现有代理配置支持 `OPENAI_API_KEY`、`ANTHROPIC_API_KEY`、`DEEPSEEK_API_KEY` 和 `OPENROUTER_API_KEY`。
2. 写一个 JSON 文件，把要纳入额度池的供应商 ID 和准确的模型 ID 填入示例。费率是每个 token 消耗的整数单位，缓存费率省略时沿用输入费率。为 `reserve` 设置单次调用的预留额，覆盖常见的大输入和长输出。
3. 设置 `OM_MODEL_CREDIT_RATES_FILE` 指向该文件后启动服务。服务器启动时读取文件，并按其中的供应商和模型启用记账。启用记账的供应商线路只接受已登记的模型 ID。

```json
{
  "openai": {
    "demo-chat": {
      "input_per_token": 3,
      "output_per_token": 5,
      "cache_read_per_token": 1,
      "reserve": 100000
    }
  },
  "anthropic": {
    "demo-messages": {
      "input_per_token": 2,
      "output_per_token": 5,
      "cache_read_per_token": 1,
      "cache_write_per_token": 3,
      "reserve": 100000
    }
  }
}
```

费率文件只需要模型和费率。对于所列模型，代理支持 Chat Completions、前台 Responses 和 Anthropic Messages 的 JSON 与流式响应，Chat Completions 流会请求返回用量。支持的兼容字段包括 DeepSeek 的缓存命中数。 [OpenAI Chat Completions](https://developers.openai.com/api/reference/resources/chat) · [Anthropic 流式接口](https://platform.claude.com/docs/en/build-with-claude/streaming) · [DeepSeek Chat Completions](https://api-docs.deepseek.com/api/create-chat-completion/)

空间所有者可用已有的设备令牌入账。重复提交相同流水号、金额和有效期会返回原收据。需要到期日时传入 `expires_at`，单位为 Unix 毫秒。

```bash
curl -fsS http://127.0.0.1:4939/api/v1/model-credits/batches \
  -H "Authorization: Bearer ${OM_OWNER_TOKEN}" \
  -H 'Content-Type: application/json' \
  --data '{"reference":"team-allocation-01","units":1000000}'

curl -fsS http://127.0.0.1:4939/api/v1/model-credits \
  -H "Authorization: Bearer ${OM_OWNER_TOKEN}"
```

可以继续登记其他批次。成员沿用工作台原来的会话入口，并使用已配置的模型。

| 接口 | 用途 |
| --- | --- |
| `GET /api/v1/model-credits` | 看空间可用额、欠额和本人用量。所有者和管理员还能看成员汇总。 |
| `POST /api/v1/model-credits/batches` | 所有者登记一笔额度。 |
| `PUT /api/v1/model-credits/members/{id}/cap` | 为可管理的成员设置累计上限，例如 `{"units":250000}`。 |
| `DELETE /api/v1/model-credits/members/{id}/cap` | 取消该成员的自定义上限。 |
| `GET /api/v1/model-credits/calls?limit=25` | 查看最近的调用、额度和计量状态。成员看自己，所有者和管理员看空间内全部。 |

代理在额度不足时向智能体的模型客户端返回 HTTP 402。上游对话接口和空间账本接口可分别用本地测试验证。

```bash
cargo test -p om-server --test model_credits
```
