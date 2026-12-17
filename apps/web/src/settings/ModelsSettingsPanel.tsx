import { Layers3, ShieldCheck } from "lucide-react";
import { SubscriptionPoolsPanel } from "../components/SubscriptionPoolsPanel";
import { KeyProxyStatusPanel } from "../components/TeamConsole";
import type { OpenMirasimClient } from "../protocol/client";
import type { Principal } from "../protocol/types";

export interface ModelsSettingsPanelProps {
  client: OpenMirasimClient;
  principal: Principal | null;
  revision?: number;
}

export function ModelsSettingsPanel({
  client,
  principal,
  revision = 0,
}: ModelsSettingsPanelProps) {
  return (
    <div className="settings-section-stack" id="settings-models-panel">
      {client.team ? (
        <div className="settings-card settings-card-flush">
          <SubscriptionPoolsPanel
            api={client.team}
            principal={principal ?? undefined}
            revision={revision}
          />
        </div>
      ) : (
        <div className="settings-card">
          <div className="settings-card-head">
            <div>
              <h3 className="settings-card-title">
                <Layers3 size={15} />
                <span>模型订阅池与账号导入</span>
              </h3>
              <p className="settings-card-desc">
                当前连接未启用协作空间接口（如本地 Mock 模式），连接完整 `om-server` 后可在此集中管理模型订阅池与多账号轮换。
              </p>
            </div>
          </div>
        </div>
      )}

      <div className="settings-card">
        <div className="settings-card-head">
          <div>
            <h3 className="settings-card-title">
              <ShieldCheck size={15} />
              <span>上游凭据代理状态</span>
            </h3>
            <p className="settings-card-desc">
              检查宿主机 KeyProxy 暴露给沙箱会话的模型供应商入口。
            </p>
          </div>
        </div>
        <KeyProxyStatusPanel client={client} revision={revision} />
      </div>
    </div>
  );
}
