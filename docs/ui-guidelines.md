# Ride 视觉与交互设计规范（Cathedral Stained Glass UI Guidelines）

本文档定义 Ride（Tier-1 壳 `crates/ride-tauri/ui` 与所有 Tier-2 模块 UI `crates/ride-std/ui`）的唯一视觉语法。所有新建或修改页面的 Agent **必须先读本文档，再写 JSX/TSX**，并直接复用 `@ride/ui` 与 `@ride/tokens` 提供的原语，禁止退回通用 Tailwind 习惯写法。

---

## §1 单一画布与单一分组材质

- **窗口只有一个环境画布**：`ride-ambient-canvas` 提供全局微光背景，页面内容不自行铺设底色或整块半透明遮罩。
- **顶层分组只有一个容器原语**：所有设置分组、列表分组、资源集合一律使用 `@ride/ui` 的 **`<GlassSection variant="card">`**（底层为无边框 `glass-pane-card divide-y divide-glass-lead-line-subtle overflow-hidden rounded-2xl`）。
  - Header、每一条数据行、空状态提示、错误横幅**全部收拢在同一张 `GlassSection` 卡片内部**，依靠内部 `1px` 铅线 `divide-glass-lead-line-subtle` 分隔。
- **卡片内部的子集合使用 `variant="inset"`**：嵌套列表（例如供应商展开后的模型列表）使用 `<GlassSection variant="inset">`，仅保留 `rounded-xl border border-glass-lead-line-subtle` 细线轮廓，**严禁在 `glass-pane-*` 内再嵌套另一层 `glass-pane-*`**（禁止双重模糊与双重阴影）。
- **浮动浮层统一材质（`glass-pane-overlay`）**：所有浮动浮层（`DropdownMenu`、`ContextMenu`、`Popover`、`Select`、`Dialog`、`MorphDrawer`、`TopFab`、`Toast`、`Tooltip`、`slash-menu`、图片灯箱工具条）一律共享唯一语义类 `glass-pane-overlay`，由 `@ride/tokens` 中的 `--glass-overlay-opacity` / `--glass-overlay-bg` / `--glass-overlay-backdrop` 统一控制透明度与柔和模糊（且在 `mobile-alpha` 档位下保留该模糊），**严禁**在各组件或调用处各自覆盖浮层透明度或模糊。
- **语义化玻璃面**：仅用于状态提示条（如错误横幅 `glass-mosaic-rose`）或气泡高亮，不用于普通表单卡片背景。

---

## §2 标准分组解剖学（基准：`CentralExtensionsSection`、`ModuleConfigView`）

每个 `GlassSection` 必须遵循统一的四段式结构：

1. **Header（`<GlassSectionHeader>`）**：
   - 左侧：标题（`text-sm font-medium text-foreground`）+ 可选数量（`font-mono text-xs text-muted-foreground tabular-nums`）+ 可选状态徽章 + 可选一行说明（`text-xs text-muted-foreground`）。
   - 右侧：主创建/刷新操作（如 `+ 添加供应商`、`+ 安装模块`）**必须放在 Header 右侧**，主创建按钮统一使用 **`<Button variant="cobalt" size="sm">`**（嵌套 `inset` 分组用 `size="xs"`）。
   - **严禁**把分组标题裸露在画布上，**严禁**用横跨画布的 `<hr>` 分隔分组，**严禁**在卡片下方左下角孤零零挂一个灰色 `+ 添加` 按钮。
2. **Banner（可选）**：校验失败或保存错误横幅放在 Header 下方、卡片内 `px-4 py-3` 区域，使用 `glass-mosaic-rose`。
3. **空状态（`<GlassSectionEmpty>`）**：
   - 空状态**必须位于同一个 `GlassSection` 卡片内**居中展示（`py-7 text-xs text-muted-foreground`；嵌套 `inset` 分组用 `py-5`），确保有数据与无数据的分组具有完全一致的卡片轮廓与材质。
   - **严禁**使用 `border-dashed` / `border-dotted` 虚线框占位。
4. **可折叠/列表行**：
   - 顶层行高度统一 `min-h-[52px] px-4 py-2.5` + `ride-pressable-row`（嵌套 `inset` 行用 `min-h-11 px-3.5 py-2`）。
   - 折叠指示统一使用 `ChevronRight`（展开时 `rotate-90`），整行可点击展开/收起。
   - **折叠态低噪**：不在折叠态每一行右侧常驻刺眼的垃圾桶/删除按钮；危险删除动作统一放入**展开面板或详情页**（使用 `Button variant="destructive" size="xs"`）。

---

## §3 页内目录导航（`<GlassOutlineNav>`）

- 多分组长页面（如 Setting / 模块配置）需要目录跳转时，**必须使用无框轻量的 `<GlassOutlineNav>`**：
  - 无背景卡片、无阴影、无模糊；仅一条 `1px` 左侧铅线 `border-l border-glass-lead-line-subtle`。
  - 激活项通过 `-ml-px border-l-2 border-primary font-medium text-foreground` 指示，未保存变更仅使用一颗极简 `size-1.5 rounded-full bg-primary` 圆点提示。
  - 与右侧首个 `GlassSection` 顶部对齐（桌面端 `sticky`，窄屏折叠在顶部）。
- 目录激活态（`active`）必须严格由滚动容器与分区的真实几何位置单一派生（`computeActiveSectionKey`）：点击目录项仅触发 `scrollIntoView` 滚动请求，**严禁在 `onClick` 或初始化时乐观/强制 `setActiveKey`**，也严禁在页面高度不足以将目标分区滚至阅读线时强行把 `active` 切到目标项或末项。

---

## §4 字体层级与中英文混排

- **正文 / 标题 / 按钮**：使用默认无衬线 UI 字体（`text-sm` 标题/主文本，`text-xs` 说明与辅助文本）。
- **技术标识**：模块 ID、版本号、计数、协议名（如 `anthropic_messages`）、URL、命令、环境变量键名统一使用 **`font-mono`**（数字加 `tabular-nums`）。
- **中英文混排间距**：由模板/动态变量拼接的中英文文案必须通过 `formatCjkSpacing` 补齐空格（例如 `添加 MCP 服务`、`尚未配置 MCP 服务。`，**严禁**出现 `添加MCP 服务`）。

---

## §5 Do / Don't 机械门禁对照表

以下禁用写法已接入 **`glass-shadcn.test.tsx`**（覆盖 `crates/ride-std/ui/src` 与 `crates/ride-tauri/ui/apps/shell/src` 全部生产 `.tsx` 文件），并在独立 Reviewer 评审的 D7 维度中检查：

| 场景 | ❌ 严禁（机械门禁直接拦截） | ✅ 正确写法 |
| --- | --- | --- |
| 空状态占位框 | `border-dashed` / `border-dotted`（仅文件拖拽蒙层允许标注 `// ui-guideline-allow: dropzone`） | `<GlassSection><GlassSectionHeader ... /><GlassSectionEmpty>...</GlassSectionEmpty></GlassSection>` |
| 分组间分隔线 | `<hr />` 或 `border-border` / `divide-border` | `GlassSection` 卡片间距 `gap-5`，卡片内 `divide-glass-lead-line-subtle` |
| 嵌套子列表底色 | `bg-foreground/[0.02]` 或在 `glass-pane-*` 内再套 `glass-pane-*` | `<GlassSection variant="inset">` |
| 描边按钮 | `variant="outline"` / `variant="outlined"` | 主创建用 `variant="cobalt"`，次级用 `variant="tonal"`，轻量图标用 `variant="ghost"` |
| 分组主创建按钮 | 挂在卡片外部左下角的灰色 `variant="tonal"` 按钮 | 收入 `<GlassSectionHeader actions={<Button variant="cobalt" size="sm">...</Button>} />` |
| 页内锚点目录 | 带厚重阴影和模糊背景的独立悬浮卡片 | `<GlassOutlineNav>`（无框 + 左侧铅线 + 激活细条） |
