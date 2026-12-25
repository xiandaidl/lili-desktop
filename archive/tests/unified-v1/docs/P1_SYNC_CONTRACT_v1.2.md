# 《狸狸通讯社》× 钉钉智能决策工作台 P1 数据同步契约修订说明（v1.2）

- **状态**：已在独立隔离副本 `dingtalk-workbench-p1-v1.2` 完成实现与自动化测试，并在独立 HTTPS 隔离环境 `https://p1-v12-stage.example.invalid` 就绪；生产环境、`p1-stage`（保留 `seq=34` 现场）、冻结 P1 v1.1 与 P2-A 均未改动。
- **兼容性**：**纯增量字段修订（100% 向后兼容 v1.1）**。`api_version` 仍为 `"1"`，原有路径、参数、事件名、分页与游标格式、对账计数结构均保持不变。

---

## 一、契约变更明细

### 1.1 `reply_logs` 新增稳定字段 `reply_attempt_id`

所有返回 `reply_log` 的位置均新增必填非空字符串字段 `reply_attempt_id`：
- `GET /api/v1/sync/snapshot` → `items[].reply_logs[].reply_attempt_id`
- `GET /api/v1/sync/changes` → `events[event_type="reply_log.created"].payload.reply_log.reply_attempt_id`
- `POST /api/v1/cards/{card_id}/reply` → `reply_log.reply_attempt_id`
- `GET /api/v1/cards` / `GET /api/v1/cards/{card_id}` → `reply_logs[].reply_attempt_id`
- `audit_logs`（`action="reply_card"`）→ `details.reply_attempt_id`（辅助关联，可选消费）

#### 生成、持久化与重试语义

| 场景 | `reply_attempt_id` 行为 | 格式示例 |
|---|---|---|
| **新的回复尝试**（成功、失败或无 `open_task_id`） | 每次真实发送尝试在落库前生成全局唯一值并持久化至 `reply_logs.reply_attempt_id`（唯一索引 `idx_reply_logs_attempt_id`） | `ra_9f4c2a1b8e7d6c5a4b3c2d1e` |
| **同一次尝试跨世代恢复** | 随数据库备份/恢复/轮换 epoch 原样保留，新世代全量快照与旧世代事件返回完全一致的 `reply_attempt_id` | 同上（跨世代不变） |
| **失败后的真实重试** | 失败回复不缓存 `Idempotency-Key`，再次发起回复视为新的真实尝试，生成**新的** `reply_attempt_id`，即使卡片、正文、时间（同一秒）或幂等键完全相同 | `ra_1a2b3c4d5e6f7a8b9c0d1e2f`（不同编号） |
| **成功回复的幂等重放** | 命中 `idempotency_keys` 缓存直接返回原响应，不新写 `reply_logs` 也不发新增量事件，`reply_attempt_id` 与首次成功一致 | 与首次成功相同 |
| **历史旧库迁移回填（pre-v1.2）** | `Database.init_schema()` 自动检测缺列执行 `ALTER TABLE` 并按下方规范确定性回填 | `ra_leg_830781926fd082478170ff95` |

### 1.2 跨世代重建实体稳定锚点更新（替代 v1.1 第 4.3 节 `reply_logs` 行）

| 实体 | 跨世代/重建稳定锚点 | 仅同世代有效 | 桌面端恢复原则 |
|---|---|---|---|
| `reply_logs` | **`reply_attempt_id`**（唯一主锚点，覆盖成功、失败、无 `open_task_id` 及历史迁移记录）；`open_task_id` 仅作上游回执参考 | `reply_logs.id` | **统一按 `reply_attempt_id` 幂等合并去重**；同一次失败/成功尝试跨世代不重复展示，不同真实重试各自独立保留 |

---

## 二、历史 v1.1 回复记录 `reply_attempt_id` 确定性回填规范

面向服务端数据库升级与 Windows 端本地已有 v1.1 历史归档升级，双方严格采用同一套规范算法，确保在无额外迁移接口的情况下也能逐位对齐。

### 2.1 字段顺序、空值处理与编码规范（算法版本 `v1`）

将以下 **11 个字段**严格按顺序转为字符串后，使用 **ASCII Unit Separator（`0x1F`，即 `\x1f`）** 拼接，以 **UTF-8** 编码计算 **SHA-256**，取**小写十六进制前 24 位（96 bit）**，加前缀 **`ra_leg_`**。

| 序号 | 字段名 | 规范化与空值处理规则 |
|---:|---|---|
| 1 | 算法版本字面量 | 固定字符串 `"v1"` |
| 2 | `profile_id` | `null`/缺失 → `""`；保留原始大小写，不做 trim |
| 3 | `target_type` | `null`/缺失 → `""`（通常为 `"group"` 或 `"dm"`） |
| 4 | `target_ref` | `null`/缺失 → `""`（群聊为 `conversation_id`，单聊为对象名） |
| 5 | `status` | `null`/缺失 → `""`（`"sent"` 或 `"failed"`） |
| 6 | `open_task_id` | `null`/缺失 → `""` |
| 7 | `send_status` | `null`/缺失 → `""`（如 `"SUCCESS"` / `"FAILED"` / `"TIMEOUT"` / `"ERROR"`） |
| 8 | `source` | `null`/缺失/纯空白 → 回退默认 `"web"`；否则取 `strip()` 后字符串 |
| 9 | `actor` | `null`/缺失 → `""` |
| 10 | `created_at` | 归一化为 `Asia/Shanghai` 的 ISO-8601 秒级格式 `YYYY-MM-DDTHH:MM:SS+08:00`：<br>• `null`/纯空白 → `""`<br>• `YYYY-MM-DD HH:MM:SS` 或无时区 ISO → 视为 `Asia/Shanghai`（`+08:00`）<br>• 带 `Z`/`z` 或显式时区偏移（如 `+00:00`）→ 换算为 `+08:00` 并截断/精确到秒（`timespec="seconds"`，不含毫秒）<br>• 无法解析的非标字符串 → 保留 `strip()` 原串 |
| 11 | `content` | `null`/缺失 → `""`；**保持 JSON 原始 UTF-8 字符串，不做 trim、不做换行符改写、不做大小写折叠** |

> **刻意排除的字段**：`reply_logs.id`（自增主键）与 `card_id`（跨世代/重建可能漂移）不参与哈希，保证同一历史回复记录在备份恢复或跨世代场景下算得完全一致的基础标识。

### 2.2 同秒完全相同重试的碰撞消歧规则

- **同数据库 / 同世代内**：将待回填的历史记录按 `(id ASC)` 排序依次分配。若某条记录的 `base_id = ra_leg_<24hex>` 已被同世代中更早的记录占用，则依次尝试 `f"{base_id}_2"`、`f"{base_id}_3"` …… 直到唯一。
- **跨世代历史去重（Windows 本地升级关键）**：
  - 若 Windows 本地升级前已分别从旧世代（如 `ep_b1d1556ab6034871`）和新世代（如 `ep_567fba4212954d7b`）拉入同一条 v1.1 失败回复的重复副本：
  - **先在每个 `(epoch_id)` 内部**按 `server_reply_log_id ASC` 计算每条记录的回填标识（同世代同秒第 1 次为 `ra_leg_<24hex>`，同世代同秒第 2 次真实重试为 `ra_leg_<24hex>_2`）；
  - **再跨世代按最终回填标识合并**：不同世代中具有相同 `ra_leg_<24hex>`（同一序号位）的记录视为同一次历史回复尝试并合并为一条，消除跨世代重复展示。

### 2.3 更可靠的双阶段升级建议（推荐 Windows 端采用）

仅靠客户端独立重算哈希虽已覆盖绝大多数场景，但在极端情况（例如历史库某字段被手工修补、或旧端保存的时间精度略有差异）仍可能出现偏差。**推荐 Windows 端采用“同世代服务端权威直绑 + 跨世代规范哈希回填”双阶段方案**（无需新增额外服务端接口）：

1. **阶段 1（本地一次性兼容迁移）**：先按第 2.1 / 2.2 节规范为本地所有缺少 `reply_attempt_id` 的历史 v1.1 回复行补齐 `ra_leg_*`（先世代内消歧、再跨世代合并已有重复副本）。
2. **阶段 2（首次连通 v1.2 服务端时的权威校准）**：当服务端原库平滑升级到 v1.2（保留 `epoch_id` 与 `reply_logs.id`）后，客户端对当前同世代记录可优先用 **`(epoch_id, server_reply_log_id)`** 直接绑定服务端返回的权威 `reply_attempt_id`，并同步更新本地行（若旧世代已有 `ra_leg_*` 合并记录，一并对齐至权威值）。
3. **v1.2 之后的新记录**：全部由服务端持久化生成 `ra_<24hex>`，客户端仅按 `reply_attempt_id` 主键幂等 upsert，不再依赖哈希或组合键。

### 2.4 规范虚构测试向量（与 `test_vectors_legacy_backfill.json` 逐字节一致）

| 向量 | 场景说明 | `normalized_created_at` | `expected_reply_attempt_id` |
|---|---|---|---|
| `vec1_sent_normal` | 标准成功回复（`+08:00`、`BIZ_DEMO_1001`） | `2026-12-23T09:10:00+08:00` | `ra_leg_830781926fd082478170ff95` |
| `vec2_failed_empty_open_task_id` | 失败回复，`open_task_id=null` | `2026-12-23T10:05:00+08:00` | `ra_leg_dd9276cafc6a4f60863fa744` |
| `vec3_null_source_and_utc_z_multiline_unicode` | `source=""` 回退 `web`、`2026-12-23T02:30:00Z` 归一化、多行与 Emoji | `2026-12-23T10:30:00+08:00` | `ra_leg_faaf42eb5fca9389f62aac21` |
| `vec4_naive_datetime_and_all_null_optionals` | 无时区 `2026-12-23 11:20:05`、全部可空字段为 `null` | `2026-12-23T11:20:05+08:00` | `ra_leg_95f252225b41d9ee8e2d8ba7` |
| `vec5_same_second_collision_second_row` | 同世代同一秒与 `vec2` 字段完全相同的第 2 条真实历史重试 | `2026-12-23T10:05:00+08:00` | `ra_leg_dd9276cafc6a4f60863fa744_2` |

---

## 三、模拟适配器标识分配修订（仅 mock 适配器，不影响真实上游）

1. **`MockGoogleTasksAdapter.create_task()`**：
   - 改为 `mock-gtask-{safe_sync_key}-{sha256(sync_key)[:8]}`（如 `mock-gtask-card_7-...`、`mock-gtask-card_8-...`）。
   - 不同 `sync_key` 跨独立 CLI 进程/重启绝不重复；同一 `sync_key` 仍保持确定性去重。
2. **`MockDwsSender.send_reply()`**：
   - 成功发送生成 `MOCK_TASK_{seq}_{uuid10}` / `MOCK_BIZ_{seq}_{uuid10}`；
   - 失败发送生成 `MOCK_TASK_FAIL_{seq}_{uuid10}`，且支持 `fail_next(..., include_open_task_id=False)` 输出 `open_task_id=""`。
   - 成功与失败、多次真实调用、跨进程均不碰撞。
