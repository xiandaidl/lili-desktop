# 《狸狸通讯社》× 钉钉智能决策工作台 统一合并契约说明（P1 v1.2 + P2-A v1.1）

- **代码基线**：独立隔离副本 `dingtalk-workbench-unified`
- **合并组成**：P1 归档只读同步 **v1.2**（[P1_SYNC_CONTRACT_v1.2.md](P1_SYNC_CONTRACT_v1.2.md)）+ P2-A Google Tasks 统一读写代理 **v1.1**（[P2A_TASKS_CONTRACT_v1.1.md](P2A_TASKS_CONTRACT_v1.1.md)）
- **状态**：已完成 Step 1 隔离合并、全量 34 项自动化测试与原始 HTTP wire 联调包导出；暂未部署 HTTPS 或生产环境，P2-B 继续暂停。

---

## 一、统一合并新增与强化规范（相对独立分阶段基线）

### 1. `_lookup_todo_meta` 精准关联与歧义保护（`app/services/tasks_service.py`）

P2-A 返回任务列表或单个任务时，将远端 Google 任务反查关联至工作台 `todos` 表的规则升级为：

1. **按 `google_task_id` 批量加载全部候选行**（不直接覆盖同 ID 的历史重复行）。
2. **规范化 `tasklist_id` 匹配（兼容 `@default` 别名）**：
   - 将请求清单 ID 与默认清单真实 ID、`@default` 及历史空字符串 `""` 视为等价集合（仅对默认清单生效）；非默认清单严格按 `google_tasklist_id == tasklist_id` 匹配，杜绝跨清单误关联。
3. **结合 `sync_key` 与 `[sync:card_N]` 系统标记校验**：
   - 若任务 `notes` 含 `[sync:card_N]`，仅接受 `card_id == N` 或 `sync_key == "card_N"` 且匹配结果**唯一（count == 1）**的候选行；
   - 若任务 `notes` 无 `[sync:card_N]` 标记，仅在同清单候选行**严格唯一（count == 1）**时关联；若存在多条历史重复 `google_task_id`（如历史 `mock-gtask-1` 同时对应 `card_1` 和 `card_5`），**拒绝猜测，不关联任何卡片**（`origin="external_google"`, `card_id=null`, `workbench_todo_id=null`）。

### 2. 权限隔离收敛与跨客户端查单保护（`app/auth.py`、`app/services/tasks_service.py`）

- **`LEGACY_WORKBENCH_SCOPES` 收敛**：旧全局 `API_TOKEN`（岛仔插件）与旧 Web Session（`wb_session`）仅保留原有工作台权限集合 `{archive:read, workbench:decide, categories:write, sync:trigger}`，**不再自动获得 `tasks:read`、`tasks:write` 与 `attachments:ack`**。访问任意 `/api/v1/tasks/*` 接口均返回 `403 INSUFFICIENT_SCOPE`。
- **双凭据严格隔离**：
  - `archive` 凭据（`wb_arch_*`，`default_source="desktop_archive"`）：仅允许 `archive:read`；访问 `/api/v1/tasks/*` 与所有写操作返回 `403 INSUFFICIENT_SCOPE`。
  - `interactive` 凭据（`wb_int_*`，`default_source="desktop_interactive"`）：仅允许 `tasks:read`、`tasks:write`（及后续按需开放的 `workbench:decide`）；访问 `/api/v1/sync/*`、`/api/v1/stats`、`/api/v1/cards*` 返回 `403 INSUFFICIENT_SCOPE`。
  - 统一管理 CLI（`scripts/workbench_admin.py`）在签发阶段拒绝混签。
- **跨客户端查单严格隔离**：`GET /api/v1/tasks/operations/{operation_id}` 移除旧版 `is_legacy` 豁免，严格要求 `row.client_id == auth.client_id`，否则一律返回 `403 OPERATION_FORBIDDEN`。

### 3. 可重复数据库迁移与延迟回滚保护（`app/db.py`）

- `Database.init_schema()` 全程幂等可重复执行：
  - 新增 6 张表（`sync_meta`, `change_events`, `api_clients`, `sync_snapshots`, `sync_snapshot_items`, `task_operations`）与 1 列（`reply_logs.reply_attempt_id`，默认值 `''` + 条件唯一索引 `WHERE reply_attempt_id != ''`），并防御性检查 `task_operations.previous_*` 补列。
  - 已有 `epoch_id`、`baseline_seq`、`min_available_seq`、非空 `reply_attempt_id` 与 `task_operations` 在重复执行迁移后**逐字段不变**；`backfill_baseline()` 仅在当前世代无事件时建立初始基线，重复调用自动跳过。
  - 延迟回滚兼容旧生产代码（显式列插入 `reply_logs`）；回滚后再升级时按「停服 → `init_schema()` 补齐回退窗 `ra_leg_*` → `rotate-epoch` 重建基线 → 启服」安全恢复。

### 4. Outbox 与 P2-A 共享模拟数据与重启一致性（`app/adapters/google_tasks.py`）

- `MockGoogleTasksAdapter` 支持可选原子落盘状态文件 `state_file`（配置项 `MOCK_GOOGLE_TASKS_STATE_PATH`），并支持 `@default` 别名解析。
- Outbox `create_task()` 使用按 `sync_key` 确定性生成的唯一标识 `mock-gtask-{safe_sync_key}-{sha256(sync_key)[:8]}`，写入与 P2-A 共享的同一任务桶与状态文件。
- 重启后（重新构建容器与适配器），SQLite 中的 `task_operations` 与磁盘上的模拟任务同步恢复，避免“仅有幂等记录而实际任务消失”。

### 5. 双域状态分离（零循环写入）

- P1 `todos` 表与 `change_events` 仅记录钉钉工作台“转待办投递历史”；
- P2-A `/api/v1/tasks/*` 对任务进行的编辑、完成、恢复与删除仅作用于 Google Tasks 与 `task_operations`，**绝不反向改写 `todos`/`cards` 或向 `change_events` 写入循环事件**。
