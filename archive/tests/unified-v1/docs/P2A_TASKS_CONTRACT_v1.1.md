# 《狸狸通讯社》× 钉钉智能决策工作台 P2-A Google Tasks 统一读写契约（v1.1）

> **实现状态**：已在独立隔离副本 `dingtalk-workbench-p2a` 完成开发、修订与 26 项全量回归测试（P1 冻结副本与生产环境零改动，暂未部署，未操作真实 Google 账号）。
> **v1.1 相对 v1 的修订**：
> 1. `GET /api/v1/tasks/operations/{operation_id}` 恢复成功后，当前状态字段重置为 `http_status: 200`、`error_code: null`、`error_message: null`，历史错误迁入独立字段 `previous_error: {http_status, code, message} | null`，彻底避免客户端误判。
> 2. 明确多页同步（含全量多页与增量多页）首页与末页 `watermark_candidate` 不同时，客户端**必须保存并在整轮末页成功后提交首页的 `watermark_candidate`**，严禁用末页候选水位覆盖，防止翻页期间新增变更漏采。
> 3. 补齐删除后再次增量同步（严格单调时钟下 `deleted_at`/`updated_at` 晚于旧外部修改，确保任务绝不复活）、同 `operation_id` 载荷冲突（`409 IDEMPOTENCY_CONFLICT`）、重复删除（`200 already_deleted=true`）与多页增量中断恢复的真实原始 wire 响应。
>
> **模拟范围声明**：本轮测试与 `shanhe-p2a-wire-v1.1.zip` 原始响应均使用 `MockGoogleTasksAdapter` + 单调可控时钟模拟 Google Tasks API v1（覆盖多清单/空清单分页、`updated_min`、`show_completed`/`show_hidden`/`show_deleted`、`show_assigned=false`、独立 `deadline` 保护、`etag` 递增与 409 冲突、外部设备变更、创建后响应超时丢失及 `auth_error` 注入）。真实 Google OAuth Production 发布状态与线上 `If-Match 412` / `showDeleted` 保留窗留待受控联调验证。

---

## 一、权限与凭据分离

| 凭据角色 (`credential_role`) | 允许 Scope | 可访问范围 | 禁止越权行为 |
|---|---|---|---|
| `archive`（日记归档凭据） | `archive:read` | `/api/v1/sync/*` 与只读工作台路由 | 任何 `/api/v1/tasks/*` 读/写均返回 `403 INSUFFICIENT_SCOPE` |
| `interactive`（交互凭据，读） | `tasks:read` | `GET /api/v1/tasks/lists`、`GET /api/v1/tasks`、`GET /api/v1/tasks/operations/{operation_id}` | 写操作返回 `403`；`/api/v1/sync/*` 返回 `403` |
| `interactive`（交互凭据，读写） | `tasks:read`, `tasks:write` | 上述读接口 + 创建/编辑/完成/恢复/删除 | 不可绕过调用 `archive:read` 或 `workbench:decide`（需另行授权） |

- Google OAuth 凭据与代理通道全部由云端托管，桌面端无需配置 Google API。
- 限流沿用 `api_clients.rate_limit_rpm` 滑动窗口，超限返回 HTTP `429 RATE_LIMITED` + `Retry-After`。

---

## 二、接口清单与核心语义

| 方法 | 路径 | 权限 | 用途 |
|---|---|---|---|
| `GET` | `/api/v1/tasks/lists` | `tasks:read` | 分页获取全部可访问清单（含个人清单），参数 `page_token`、`page_size`(1–100) |
| `GET` | `/api/v1/tasks` | `tasks:read` | 按单个 `tasklist_id` 严格分页拉取任务；参数 `tasklist_id`（必填）、`page_token`、`page_size`(1–100)、`show_completed`(默认 true)、`show_hidden`(默认 true)、`show_deleted`(默认 true)、`show_assigned`(默认 false，首版传 true 返回 `400 UNSUPPORTED_OPTION`)、`updated_min`(RFC3339) |
| `GET` | `/api/v1/tasks/operations/{operation_id}` | `tasks:read` | 查询写操作持久化结果；当 `create` 处于 `unknown` 且 `reconcile=true`（默认）时，自动全分页扫描目标清单按 `[op:<operation_id>]` 核对并恢复为 `succeeded`；成功后当前 `http_status=200, error_code=null, error_message=null`，历史错误保留在 `previous_error` |
| `POST` | `/api/v1/tasks` | `tasks:write` | 独立新建任务（无需伪造钉钉卡片，`card_id=null`, `origin="desktop_standalone"`）；必填 `tasklist_id`, `title`, `operation_id`，可选 `user_notes`, `due_date` + 可选头 `Idempotency-Key`（须与 `operation_id` 一致） |
| `PATCH` | `/api/v1/tasks/{tasklist_id}/{google_task_id}` | `tasks:write` | 编辑任务（清单只读，首版不支持跨清单移动，尽管上游 `tasks.move` 支持 `destinationTasklist`）；支持 `title?`, `user_notes?`, `due_date?`, `expected_etag?`（或 `If-Match`）, `operation_id` |
| `POST` | `/api/v1/tasks/{tasklist_id}/{google_task_id}/complete` | `tasks:write` | 标记完成（`task_status="completed"`, `completed_at` 非空） |
| `POST` | `/api/v1/tasks/{tasklist_id}/{google_task_id}/reopen` | `tasks:write` | 恢复未完成（`task_status="needsAction"`, `completed_at=null`） |
| `DELETE` | `/api/v1/tasks/{tasklist_id}/{google_task_id}` | `tasks:write` | 删除任务（Query `operation_id` 或 `Idempotency-Key`，可选 `expected_etag` / `If-Match`）；对已删除任务重复删除幂等返回 `200` (`already_deleted=true`) |

> 原有钉钉卡片转待办路径 `POST /api/v1/cards/{card_id}/todo` 继续走服务端异步 Outbox，与桌面直写路径完全独立互不干扰。

---

## 三、分页、增量水位、中断恢复与计数判定规则

1. **复合主键**：桌面正式库以 `(tasklist_id, google_task_id)` 作为任务唯一标识。
2. **多页候选水位与中断恢复规则**：
   - 每页请求在调用上游前生成 `watermark_candidate = utc_now - 5s`（RFC3339）。
   - 多页拉取（无论全量还是增量）跨越多秒时，首页与末页的 `watermark_candidate` 不同（`W_first < W_last`）。
   - **提交规则**：客户端在拉取**首页**时暂存 `W_first`；**仅当该轮翻至末页（`has_more=false`）且全部页事务落盘本地后**，将 **`W_first`** 提交为该清单的新水位 `next_updated_min`（绝不提交 `W_last`，避免漏掉翻页期间的变更）。
   - **中断恢复**：若中途断网/退出，丢弃未提交的 `W_first`，重开后继续使用上一次已提交水位（或重新跑全量）。
3. **删除防复活保证**：
   - 正常单调时钟下，`DELETE` 更新上游任务的 `deleted=true` 与最新 `updated_at`（严格晚于先前的外部修改）；后续增量同步按新水位拉回 `is_deleted=true`，客户端合并后保持删除状态，不会因旧修改时间而复活。
4. **四种计数状态（严禁把未知当零）**：
   - **完整真零 / 完整已知**：单页全量拉取完整覆盖整个清单（含空清单）时响应直接返回 `sync_state="complete"`, `open_count_known=true`, `open_count=<N>`（空清单精确为 `0`）；多页全量拉取在每页中间返回 `sync_state="partial"`, `open_count_known=false`, `open_count=null`，待末页 `sync_state="complete"` 落盘后由桌面端本地库按已选清单精确汇总。
   - **增量 `partial` 不使基线失效**：带 `updated_min` 的增量响应固定返回 `sync_mode="incremental"`, `sync_state="partial"`, `baseline_invalidation=false`, `open_count=null`, `open_count_known=false`。桌面端在已有完整基线上增量合并后，**保持基线完整有效**并重新计算已选清单本地未完成数。
   - **离线 / 瞬时异常**：HTTP `503 UPSTREAM_UNAVAILABLE` / `504 UPSTREAM_TIMEOUT`，`sync_ok=false`, `open_count=null`, `open_count_known=false`, `retryable=true`。
   - **授权异常**：HTTP `503 GOOGLE_AUTH_EXPIRED`，`sync_ok=false`, `open_count=null`, `open_count_known=false`, `retryable=false`。
   - **临时视图筛选**：已完成视图、关键词搜索为空、日期筛选均只影响展示，不改变桌面便签板未完成总数。

---

## 四、日期、`deadline` 保护、备注标记与三态模型

1. **`due_date` 与 `deadline`**：
   - 契约统一使用纯日期字符串 `due_date: "YYYY-MM-DD"`（映射 Google `due: "YYYY-MM-DDT00:00:00.000Z"`）。
   - `PATCH` 中**缺省 `due_date` 键 = 保留原日期**；**显式 `"due_date": null` = 清空截止日期**。
   - 服务端仅使用 `PATCH` 发送实际变更字段，**绝不覆盖 Google 独立的 `deadline` 字段**（响应中用 `has_google_deadline` 标示是否存在）。
2. **`notes` 与 `user_notes`**：
   - 服务端同时返回原始 `notes`、纯净 `user_notes` 与提取出的 `system_markers`（如 `[sync:card_1001]`、`[op:op_xxx]`）。
   - 桌面只展示、编辑、搜索 `user_notes`；`PATCH` 提交 `user_notes` 时，服务端先读当前任务保留全部既有系统标记并自动回拼。
3. **三态正交独立**：
   - **工作台已受理**：`server_accepted`（`true`/`false`）与 `operation_state`（`processing` / `succeeded` / `failed` / `unknown`）
   - **Google 已同步**：`google_synced`（`true`/`false`）与 `google_sync_status`
   - **用户已完成**：`task_status`（`needsAction` / `completed`）、`completed_at`、`is_deleted`

---

## 五、持久化幂等（≥30 天）、历史错误分离与错误码表

- 所有写操作持久化于 SQLite `task_operations` 表（默认保留 35 天 ≥30 天），**服务重启后重放原 `operation_id` 仍直接返回持久化结果（`idempotent_replay=true`），不重复写上游**。
- **当前状态与历史错误分离**：查单接口 `GET /api/v1/tasks/operations/{operation_id}` 在操作最终 `succeeded` 后，`http_status` 为成功状态码（`200`/`201`），`error_code` 与 `error_message` 为 `null`；若此前经历过超时/失败后恢复，历史错误仅记录在 `previous_error: {"http_status": 504, "code": "UPSTREAM_TIMEOUT", "message": "..."}` 中。

| HTTP | `error.code` | `retryable` | 触发场景与客户端动作 |
|---|---|---|---|
| `400` | `INVALID_REQUEST` / `INVALID_DATE` / `UNSUPPORTED_OPTION` | `false` | 参数缺失、`Idempotency-Key` 与 `operation_id` 不一致、日期格式错误、`show_assigned=true` |
| `401` | `UNAUTHENTICATED` / `TOKEN_EXPIRED` / `TOKEN_REVOKED` | `false` | 桌面凭据无效/过期/撤销 |
| `403` | `INSUFFICIENT_SCOPE` / `OPERATION_FORBIDDEN` | `false` | 缺少 `tasks:read` / `tasks:write`（如 `archive:read` 越权）或查他人操作 |
| `404` | `TASK_DELETED` / `TASKLIST_OR_TASK_NOT_FOUND` / `OPERATION_NOT_FOUND` | `false` | 外部已删任务的写操作（移出队列并本地标删）、清单不存在、未知操作 ID |
| `409` | `TASK_CONFLICT` | `false` | `etag` 冲突，响应体附带 `latest_task`，提示用户合并或强制重试 |
| `409` | `IDEMPOTENCY_CONFLICT` | `false` | 复用已有 `operation_id` 但请求载荷/动作不同 |
| `409` | `OPERATION_IN_PROGRESS` | `true` | 同一 `operation_id` 仍在并发执行中，稍后查询结果 |
| `429` | `RATE_LIMITED` | `true` | 超限流阈值，按 `Retry-After` 退避 |
| `503` | `GOOGLE_AUTH_EXPIRED` | `false` | 云端 Google OAuth 失效，返回 `sync_ok=false, open_count=null, open_count_known=false` |
| `503` | `UPSTREAM_UNAVAILABLE` | `true` | Google 5xx/429/代理瞬断，指数退避重试 |
| `504` | `UPSTREAM_TIMEOUT` | `true` | 上游超时结果未知（`operation_state="unknown"`），先查 `/operations/{id}` 或带原 `operation_id` 重试 |
