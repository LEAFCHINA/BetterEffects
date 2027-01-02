//! Simplified Chinese translations for BAE Raid UI strings.

use bae_ui::tr;

/// Static `(en, zh-CN)` translation table registered into `bae-i18n`.
pub const ZH: &[(&str, &str)] = &[
    // 4-tab layout & header controls
    ("Project", "工程"),
    ("Comp", "合成"),
    ("Party", "小队"),
    ("Chat", "聊天"),
    ("Global channel", "全服频道"),
    ("Mute chimes", "静音提示音"),
    ("Unmute chimes", "开启提示音"),
    ("Show spatial pins", "显示空间标注"),
    ("Hide spatial pins", "隐藏空间标注"),
    ("Show danmaku", "显示弹幕"),
    ("Hide danmaku", "隐藏弹幕"),
    ("HUD Pins", "标"),
    ("Danmaku", "弹"),
    ("HUD Sound", "音"),
    ("HUD Settings", "设"),
    ("Raid HUD Settings", "画面 HUD 设置"),
    ("HUD scale", "画面 UI 缩放"),
    ("Danmaku size", "弹幕字号"),
    ("Danmaku opacity", "弹幕不透明度"),
    ("Pin & lasso opacity", "图钉与框选不透明度"),
    ("Chime volume", "提示音量"),
    ("Chat hotkey", "发弹幕热键"),
    ("Off", "关"),
    ("Ping trigger", "标点触发键"),
    ("Laptop ping trigger", "笔记本标点触发键"),
    ("Ping toast notice", "标点左下角通知"),
    ("Plugin checkup banner", "插件缺失横幅"),
    (
        "Shift+Alt+Middle: Pin / Lasso",
        "Shift+Alt+中键：单击图钉 / 拖动圈选",
    ),
    (
        "Middle click: Pin · Drag: Lasso",
        "中键单击：图钉 · 按住拖动：圈选标记",
    ),
    ("Ping wheel (max 8)", "标点轮盘（最多 8 个）"),
    ("Add signal", "添加标点"),
    ("Cycle color", "切换颜色"),
    ("Remove signal", "删除标点"),
    ("Reset defaults", "恢复默认"),
    ("Appearance", "外观与缩放"),
    ("Controls & Audio", "快捷键与音效"),
    ("Overlays", "画布叠加"),
    ("{n} online", "{n} 人在线"),
    ("Clear status", "正常"),
    ("{n} open", "{n} 待处理"),
    ("Connecting...", "连接中…"),
    ("Reconnecting...", "重连中…"),
    ("Disconnected", "已断开"),
    ("Expand room card", "展开房间成员"),
    ("Collapse room card", "折叠房间成员"),
    ("Click to jump to their view", "点击跳转到对方画面"),
    ("Click to return to your view", "点击跳回之前位置"),
    ("Return", "返回原合成"),
    ("Return to {comp}", "返回原合成：{comp}"),
    ("Ping", "标点"),
    ("Notified: {names}", "已提醒：{names}"),
    ("Reminders", "提醒"),
    ("Mark all read", "全部已读"),
    ("Clear all", "清空"),
    ("No @ mentions yet", "暂无 @ 提醒"),
    ("@Mention", "@提醒"),
    ("{name} mentioned you", "{name} @了你"),
    ("Me", "我"),
    ("Hide HUD", "隐藏 HUD"),
    ("Show Raid HUD", "显示协作 HUD"),
    ("Lock HUD (click-through)", "锁定 HUD（鼠标穿透）"),
    ("Unlock HUD", "解锁 HUD（当前鼠标穿透）"),
    // 6-state auto-detected & 2 manual status labels
    ("Adjusting", "调参数"),
    ("Keying & mask", "抠像与蒙版"),
    ("Rendering comp", "渲染中"),
    ("Preview playback", "回放预览"),
    ("Text & shape", "文字与形状"),
    ("AFK", "暂离"),
    ("Manual", "手动"),
    ("Current status", "当前状态"),
    ("Hold this comp", "别动此合成"),
    ("Need help", "请支援"),
    ("Auto-detected", "自动识别"),
    // Support workflow & warning ribbon
    ("What do you need help with?", "需要支援什么？"),
    ("Complete support", "完成支援"),
    ("HELP NEEDED", "请支援，救救我"),
    ("Support", "支援"),
    ("· {name} claimed", "· {name} 已接手"),
    ("Claim", "接手"),
    ("Complete", "完成"),
    ("Click to jump", "点击跳转"),
    // HUD capsule & dropdowns
    ("Expand Raid HUD", "展开协作 HUD"),
    ("Collapse Raid HUD", "折叠协作 HUD"),
    ("Read-only", "只读"),
    ("Read-only · V{n} archived", "只读回看 · V{n} 已归档"),
    ("Back to V{n}", "切回 V{n}"),
    ("Back to current V{n}", "切回当前版 V{n}"),
    ("Review rounds", "审阅版本"),
    ("Current", "当前"),
    ("Next label (optional)", "新版本名称（可选）"),
    ("Archive V{n} -> V{next}", "验收归档 V{n} -> 开启 V{next}"),
    ("Save", "保存"),
    (
        "Archived round is read-only. Switch to V{n} to annotate.",
        "已归档版本为只读，切回 V{n} 后可标注。",
    ),
    // HUD bottom-left chat bar
    ("Post danmaku", "发弹幕"),
    ("Post danmaku ({key})", "发弹幕 ({key})"),
    ("This room", "本合成"),
    ("Global feed", "全服"),
    ("Danmaku text...", "输入弹幕内容…"),
    ("Quick phrases", "词"),
    // Project tab — stage pipeline, ready check, global version overview
    ("Project stage", "工程阶段"),
    ("In production", "制作中"),
    ("Pending review", "待审核"),
    ("Ready to render", "允许渲染"),
    ("Approved", "已定版"),
    ("Stage history ({n})", "阶段记录（{n}）"),
    ("No stage changes yet.", "暂无阶段变更记录。"),
    ("Force advance", "强制推进"),
    ("Advance reason (optional)", "推进原因（可选）"),
    (
        "Members missing assignment: {names}",
        "以下成员尚未填写工作内容：{names}",
    ),
    ("Annotated comps · V{n}", "含标注合成 · V{n}"),
    (
        "No annotated comps in this version.",
        "该版本暂无标注合成。",
    ),
    ("{n} done", "{n} 已完成"),
    ("Quests", "项目待办"),
    // Party tab
    ("Teams & Connect...", "团队与连接…"),
    ("Enable solo collab", "单机开启协作"),
    ("Exit solo collab", "关闭单机"),
    ("Solo collab mode", "单机协作模式"),
    ("Clear", "清除"),
    ("Ready check", "就绪确认"),
    ("Export ready?", "可以导出吗？"),
    ("Start check", "发起确认"),
    ("Vote ready", "就绪"),
    ("Not ready", "未就绪"),
    ("Waiting", "等待中"),
    ("Optional reason...", "可选原因…"),
    ("Summon party", "全队集合"),
    ("Come look at this frame", "来看看这一帧"),
    ("My assignment", "我的分工"),
    ("e.g. 1-30", "例如：1-30"),
    ("{name} (Me)", "{name}（我）"),
    ("Unassigned", "未填写分工"),
    ("Only you are editing.", "只有你在编辑。"),
    ("Follow", "跟随"),
    ("Following", "正在跟随"),
    ("Click to go where they are.", "点按以转到对方所在的位置。"),
    // Chat tab
    ("Attach current anchor", "附带当前锚点"),
    ("Message...", "发消息…"),
    ("Send", "发送"),
    ("No messages yet.", "暂无消息。"),
    ("No comp chat messages yet.", "当前合成暂无留言。"),
    ("Rolling last {n} messages", "保留最近 {n} 条留言"),
    ("No active composition.", "当前没有打开合成。"),
    ("just now", "刚刚"),
    ("{n}s ago", "{n} 秒前"),
    ("{n}m ago", "{n} 分钟前"),
    ("{n}h ago", "{n} 小时前"),
    ("Quick macros", "快捷短语"),
    // Project tab — Plugin Checkup
    ("Plugin checkup", "插件体检"),
    ("Plugin checkup · {n} missing", "插件体检 · 缺 {n} 个插件"),
    (
        "Plugin checkup · {n} peer-only",
        "插件体检 · {n} 个仅队友插件",
    ),
    ("All plugins aligned", "插件环境一致"),
    ("Required plugins missing ({n})", "缺少必需插件（{n}）"),
    ("Missing {n} plugin(s)", "缺 {n} 个插件"),
    ("Missing plugins ({n})", "缺失插件（{n}）"),
    (
        "Advisory only: BAE never downloads plugins automatically.",
        "仅作提示：BAE 不会自动下载或安装插件。",
    ),
    ("Expected version: {v}", "期望版本：{v}"),
    ("Used in:", "使用合成："),
    ("Installed by: {peers}", "已安装成员：{peers}"),
    ("Copy hint", "复制指引"),
    ("Edit hint", "编辑指引"),
    ("Save hint", "保存指引"),
    ("Cancel", "取消"),
    ("Delete", "删除"),
    ("Confirm?", "确认删除？"),
    (
        "Download URL or manual instruction",
        "下载链接或手动获取说明",
    ),
    ("Recommended version (optional)", "推荐版本（可选）"),
    ("Peer-only plugins ({n})", "仅队友已装插件（{n}）"),
    ("Peers: {peers}", "队友：{peers}"),
    // Annotations & quests (no-delete 4-state flow)
    ("Annotations", "标注"),
    ("Project memos", "工程备忘"),
    ("Add memo", "备忘"),
    ("Memo title...", "备忘内容…"),
    ("Archive done memos", "归档已完成备忘"),
    ("No open annotations.", "暂无待处理标注。"),
    (
        "Hint: Shift+Alt+Middle on canvas to pin or lasso.",
        "提示：在画布按 Shift+Alt+中键可钉图钉或圈选。",
    ),
    ("Unresolved", "待处理"),
    ("All", "全部"),
    ("This comp", "当前合成"),
    ("Add quest", "新增待办"),
    ("Archive resolved", "归档已完成"),
    ("Quest title...", "待办标题…"),
    ("Details (optional)...", "说明（可选）…"),
    ("Create", "创建"),
    ("No items match this filter.", "当前筛选下没有条目。"),
    ("No annotations in this version.", "该版本下暂无标注。"),
    ("Quest", "任务"),
    ("Pin #{n}", "图钉 #{n}"),
    ("Region #{n}", "区域 #{n}"),
    ("Lasso #{n}", "圈选 #{n}"),
    ("In progress", "修改中"),
    ("In review", "待审阅"),
    ("Completed", "已完成"),
    ("Archived", "已归档"),
    ("Replies ({n})", "回复（{n}）"),
    ("Reply...", "回复…"),
    ("Reply", "回复"),
    ("Pin title...", "图钉标题…"),
    ("Add pin", "添加图钉"),
    ("Add region", "添加圈选"),
    ("Region title...", "圈选说明标题…"),
    (
        "Drag lasso for region, click for pin",
        "拖拽自由圈选，单击钉图钉",
    ),
    ("Marked by {author} · {age}", "标记人：{author} · {age}"),
    ("Click to edit or reply", "点击编辑、切状态或回复"),
    ("{by} -> {state} · {age}", "{by} -> {state} · {age}"),
    // Priority banners
    ("Summon from {name}", "{name} 发起集合"),
    ("Go & Follow", "前往并跟随"),
    ("Ready check from {name}", "{name} 发起就绪确认"),
    (
        "{ready} ready · {not_ready} not ready",
        "{ready} 已就绪 · {not_ready} 未就绪",
    ),
    ("Missing {n} required plugin(s)", "缺少 {n} 个必需插件"),
    ("View checklist", "查看清单"),
    ("{name} is working on this comp", "{name} 正在精修此合成"),
    ("Dismiss", "忽略"),
    // Radial wheel
    (
        "Release on a slice · Esc cancels",
        "松开以发送标记 · Esc 取消",
    ),
    // Shell notices & validation errors
    ("Go", "前往"),
    ("Open panel", "打开面板"),
    (
        "Could not save collaboration preferences: {reason}",
        "无法保存协作偏好设置：{reason}",
    ),
    ("Missing effect added: {name}", "添加了缺失效果：{name}"),
    ("{name} started a ready check", "{name} 发起了就绪确认"),
    (
        "{name} summoned party ({chip})",
        "{name} 发起集合（{chip}）",
    ),
    (
        "{name} requested support ({chip})",
        "{name} 请求支援（{chip}）",
    ),
    (
        "{name} used missing effect: {effect}",
        "{name} 使用了缺失效果：{effect}",
    ),
    (
        "Record is too large ({bytes} / {max} bytes).",
        "条目过大（{bytes} / {max} 字节）。",
    ),
    (
        "Too many replies ({count} / {max}).",
        "回复数量已达上限（{count} / {max}）。",
    ),
    (
        "Too many open records ({count} / {max}).",
        "未归档条目已达上限（{count} / {max}）。",
    ),
    ("This project is read-only.", "当前工程为只读。"),
];

/// Register all `bae-raid-ui` Chinese translations into the shared `bae-i18n` table.
pub fn register_i18n() {
    bae_ui::i18n::register_table!(ZH);
}

/// Whether the active UI language is Simplified Chinese.
pub(crate) fn is_zh() -> bool {
    bae_i18n::lang() == bae_i18n::Lang::Zh
}

/// Translate an auto-detected or manual [`bae_raid::StatusSlot::tag`] into the active UI language.
pub fn status_tag_label(tag: &str) -> String {
    match tag {
        "auto_afk" => tr("AFK").to_owned(),
        "auto_rendering" | "rendering" => tr("Rendering comp").to_owned(),
        "auto_playing" => tr("Preview playback").to_owned(),
        "auto_keying" => tr("Keying & mask").to_owned(),
        "auto_text" => tr("Text & shape").to_owned(),
        "auto_adjusting" | "auto_editing" | "auto_grading" | "auto_animating" => {
            tr("Adjusting").to_owned()
        }
        "need_help" => tr("Need help").to_owned(),
        "caution" | "hands_off" | "caution_comp" => tr("Hold this comp").to_owned(),
        other => other.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::ZH;

    #[test]
    fn zh_table_avoids_colliding_core_keys() {
        for forbidden in ["Open", "Review", "Pin", "Ready", "Playing", "Rendering"] {
            assert!(
                !ZH.iter().any(|(en, _)| *en == forbidden),
                "colliding key {forbidden:?} must not be registered by bae-raid-ui"
            );
        }
    }
}
