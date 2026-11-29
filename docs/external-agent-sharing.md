# 外部 Agent 接入与共享

ACP（Agent Client Protocol）是编辑器和智能体交换会话、指令与流式回答的协议。OpenMira 用 ACP 把外部智能体接进已有工作会话和 Mira Bot，也能把空间助手提供给外部 ACP 客户端。[ACP v1 协议](https://agentclientprotocol.com/protocol/v1/overview) · [Mirasim 空间开放设置](https://mirasim.ai/docs/zh/team)

## 把多个 Agent 接进团队

由宿主机运维人员配置 `OM_EXTERNAL_AGENTS_FILE`。在服务器上安装对应的 ACP 程序，然后把实际程序路径和参数填入配置。下面的第二项使用自备程序的示例路径。启动 `om-server` 后，所登记的智能体会出现在默认空间的「Agent 共享」页、新建会话列表和助手配置里。[OpenCode ACP 启动说明](https://opencode.ai/docs/cli/acp/)

```json
{
  "agents": [
    {
      "id": "design-acp",
      "name": "设计 Agent",
      "description": "整理需求与拆解方案",
      "program": "/usr/local/bin/opencode",
      "args": ["acp"]
    },
    {
      "id": "review-acp",
      "name": "复核 Agent",
      "description": "检查改动和验证结果",
      "program": "/opt/openmira-agents/review-agent",
      "init_timeout_seconds": 45
    }
  ]
}
```

`id` 要在此服务器的智能体列表中唯一。`program` 可用绝对路径，也可用宿主机 `PATH` 内的程序名。`readonly_paths` 可以列出这个程序另外需要的只读运行文件或目录，`network` 控制 ACP 会话沙箱的联网选项。程序需要的模型配置由运维人员按该 Agent 的要求提供。已接入 OpenMira 模型代理的适配器可凭短期会话凭据使用共享套餐。每位成员以自己的身份开会话和发指令。

## 让外部 ACP 客户端调用空间助手

1. 在「空间助手」中准备要开放的助手，选好智能体、模型和工作区。
2. 在「Agent 共享」中选择助手、有效时间和会话上限，生成 ACP 凭据。把页面上的客户端配置交给对应的使用人。
3. 客户端将 `om-cli acp --server <服务端地址>` 配为 ACP 命令，用 `OM_AGENT_SHARE_TOKEN` 传入凭据。配置里的工作目录、模型、工具和审批权限由空间的助手配置与宿主沙箱决定。

外部请求创建独立工作会话，由分享发放人负责额度与审批。持有者只能访问这份凭据绑定的会话。凭据可以撤销，过期后也停止受理请求。修改助手的执行配置后，需要重新发放凭据。对外执行使用 Linux 沙箱，正式服务应当通过 HTTPS 接入。

成员允许使用的空间 API、MCP、工作区及终端权限沿用已有角色与会话规则。客户端可在 ACP 中收到文字流、结束与取消结果。工作会话进入审批时，发放人可在 OpenMira 工作台处理。
