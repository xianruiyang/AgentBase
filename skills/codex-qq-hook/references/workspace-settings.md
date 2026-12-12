# 工作区通知设置

## 配置文件

当前工作区配置文件：

```text
<WORKSPACE>\.codex\qq-hook-settings.json
```

`enable` 或 `disable` 在文件不存在时创建；`status` 不得创建目录、文件或补写默认字段，只在内存中用默认配置生成状态。

最小配置：

```json
{
  "default_enabled": false,
  "enabled_thread_ids": [],
  "disabled_thread_ids": [],
  "enabled_thread_names": [],
  "disabled_thread_names": [],
  "message": {
    "stop_template": "work_complete",
    "prefix": " ",
    "max_chars": 1200,
    "completion_max_chars": 700
  },
  "goal": {
    "aware": true
  }
}
```

## 字段含义

- `default_enabled`: 默认是否允许本工作区所有对话发送提醒。保持 `false`。
- `enabled_thread_ids`: 已开启提醒的对话 ID 列表。
- `disabled_thread_ids`: 已关闭提醒的对话 ID 列表。
- `enabled_thread_names`、`disabled_thread_names`: 保留字段，不用于开关提醒。
- `message.stop_template`: 完成提醒使用的消息模板，默认 `work_complete`。
- `message.prefix`: 消息前缀，默认一个空格。
- `message.max_chars`: 整条 QQ 消息最大长度。
- `message.completion_max_chars`: 完成摘要最大长度。
- `goal.aware`: 是否在当前对话仍有活跃 goal 时暂缓完成提醒，保持 `true`。

除上述字段外，不添加其他字段。
