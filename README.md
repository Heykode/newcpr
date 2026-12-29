# NewCPR

支持 Codex、xAI 和 Antigravity OAuth 账号，使用管理端创建的客户端密钥。
使用 Antigravity 前需在部署端[配置 Google OAuth 客户端](deploy/README.md#antigravity-oauth)。
Codex/xAI 提供原生 Responses，Antigravity 提供原生 GenAI；Chat Completions 按所选平台转换。
模型、Token 计数、额度及现有兼容路由的使用边界见 [接口文档](docs/api.md)。
账号分组可分别限定模型范围和[功能权限](docs/api.md#分组功能权限)。
在 Codex 账号的「个人信息」中可查看[订阅和付款状态](docs/api.md#订阅信息)，「仅查订阅」不刷新个人资料。

## 问题反馈

在仓库 Issues 中选择「接口问题反馈」「常规问题反馈」或「功能建议」。
报错请注明实际版本、触发操作和预期结果。客户端提示与网关实际返回请分开描述。
只提供脱敏片段，截图也要遮盖账号、凭据和网络地址；不要上传完整配置、请求转储或原始日志。

## 开发与官方更新合并

提交前先阅读 [AGENTS.md](AGENTS.md)；官方更新按
[合并核对清单](docs/upstream-integration-checklist.md) 和对应 `.trellis/spec/` 执行。
规则随仓库版本维护，新电脑或新会话先拉取目标分支；历史差异账不能代替当前规则。
