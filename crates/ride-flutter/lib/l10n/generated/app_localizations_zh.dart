// ignore: unused_import
import 'package:intl/intl.dart' as intl;

import 'app_localizations.dart';

// ignore_for_file: type=lint

/// The translations for Chinese (`zh`).
class AppLocalizationsZh extends AppLocalizations {
  AppLocalizationsZh([String locale = 'zh']) : super(locale);

  @override
  String get switchDaemon => '切换 Daemon';

  @override
  String get startingRide => '正在启动 Ride…';

  @override
  String get daemonStartFailed => 'Daemon 启动失败';

  @override
  String get errorDetails => '错误详情';

  @override
  String get copyErrorDetails => '复制详情';

  @override
  String get errorDetailsCopied => '已复制';

  @override
  String get errorDetailsHint => '反馈问题时请附上这些详情。';

  @override
  String get failureDaemonRunning => 'Daemon 已经在运行。';

  @override
  String get failureConfigParse => 'config.json 无法解析。';

  @override
  String get failureConfigIo => '无法读写 config.json。';

  @override
  String get failureBind => 'Daemon 无法绑定端口。';

  @override
  String get failureTransport => '无法连接 Daemon。';

  @override
  String failureApi(int status) {
    return 'Daemon 拒绝了请求（HTTP $status）。';
  }

  @override
  String get failureStream => '与 Daemon 的连接断开了。';

  @override
  String get failureCredential => 'Daemon 无法验证此客户端。';

  @override
  String get failureOther => 'Daemon 报告了一个错误。';

  @override
  String get failureInvalid => '请求无效。';

  @override
  String get failureAgentBusy => 'Agent 正在运行，暂时无法执行。';

  @override
  String get failureUnknownAgent => 'Agent 不存在。';

  @override
  String get failureUnknownStory => '故事不存在。';

  @override
  String get failureUnknownNarrator => '存档不存在。';

  @override
  String get failureUnknownCharacter => '角色不存在。';

  @override
  String get failureUnknownAsset => '资源不存在。';

  @override
  String get failureCharacterNameTaken => '角色名称已被占用。';

  @override
  String get failureAgentNameTaken => 'Agent 名称已被占用。';

  @override
  String get failureUnknownModel => '模型未配置。';

  @override
  String get failureNoModel => 'Agent 还没有模型。';

  @override
  String get failureUnknownRecord => '记录不存在。';

  @override
  String get failureUnknownQuestion => '问题不在等待回答。';

  @override
  String get failureUnknownCommand => '命令不存在。';

  @override
  String get failureUsage => '请求无法完成。';

  @override
  String get failureClosed => '工作区已关闭。';

  @override
  String get retry => '重试';

  @override
  String get messageNotSent => '未送达';

  @override
  String get connectToDaemon => '连接 Daemon';

  @override
  String hideSidebar(String shortcut) {
    return '隐藏侧边栏（$shortcut）';
  }

  @override
  String showSidebar(String shortcut) {
    return '显示侧边栏（$shortcut）';
  }

  @override
  String get closeSidebar => '关闭侧边栏';

  @override
  String get openSidebar => '打开侧边栏';

  @override
  String get newAgent => '新建 Agent';

  @override
  String get importBundleAction => '导入…';

  @override
  String get stories => '故事';

  @override
  String get agents => 'Agent';

  @override
  String get settingsTitle => '设置';

  @override
  String get settingsExport => '导出设置';

  @override
  String get settingsImport => '导入设置';

  @override
  String get settingsSensitiveWarning =>
      '导出的文件包含 API Key、MCP Token 等敏感凭据，请妥善保管，避免泄露或对外共享。';

  @override
  String get settingsImportConfirm =>
      '导入会用文件中的模型、媒体和 MCP 服务替换这台 daemon 的配置，继续？';

  @override
  String get deleteStory => '删除故事';

  @override
  String deleteStoryTitle(String name) {
    return '删除 $name？';
  }

  @override
  String get deleteStoryBody => '这个故事、它的全部存档，以及其中的角色表和对话都会被删除，且无法撤销。';

  @override
  String get waitingForAnswer => '等待回答';

  @override
  String get deleteAgent => '删除 Agent';

  @override
  String deleteAgentTitle(String name) {
    return '删除 $name？';
  }

  @override
  String get deleteAgentBody => 'Agent 及其对话将被删除。';

  @override
  String get connectDaemonTitle => '连接 Daemon';

  @override
  String get daemonUrlLocalHint => 'URL 留空则使用本机 daemon。';

  @override
  String get daemonUrlInvalid => '这不是一个 Daemon 地址。';

  @override
  String get daemonSecretHint => '密钥（仅在 Daemon 需要时填写）';

  @override
  String get daemonLocal => '本机';

  @override
  String get daemonNewConnection => '新增连接…';

  @override
  String get daemonTokenSaved => '已保存令牌';

  @override
  String get cancel => '取消';

  @override
  String get connect => '连接';

  @override
  String get delete => '删除';

  @override
  String get close => '关闭';

  @override
  String get slashCommands => '斜杠命令';

  @override
  String get helpCardHint => 'Enter 发送，Shift+Enter 换行。输入框为空时按 ↑ 取回收件箱中最新的一条。';

  @override
  String get storyStarted => '故事开始';

  @override
  String get storyContinued => '故事继续';

  @override
  String get scriptUpdated => '剧本已更新';

  @override
  String get saySomethingToStart => '说点什么开始吧。';

  @override
  String get forkFrom => '从此分叉';

  @override
  String get rewindTo => '回退到';

  @override
  String get thinking => '思考';

  @override
  String elapsedTime(String value) {
    return '$value';
  }

  @override
  String get toolUnfinished => '未完成';

  @override
  String get toolFailed => '失败';

  @override
  String get toolScriptUpdated => '剧本已更新';

  @override
  String get toolScriptUpdating => '正在更新剧本';

  @override
  String get toolStoryPublished => '故事已发布';

  @override
  String get toolStoryPublishing => '正在发布故事';

  @override
  String get toolCastAdded => '已新增角色';

  @override
  String get toolCastAdding => '正在添加角色';

  @override
  String get toolCastUpdated => '已更新角色';

  @override
  String get toolCastUpdating => '正在更新角色';

  @override
  String get toolCastRemoved => '已移除角色';

  @override
  String get toolCastRemoving => '正在移除角色';

  @override
  String get toolLogAdded => '已记录剧情发展';

  @override
  String get toolLogAdding => '正在记录剧情发展';

  @override
  String get toolLogsRead => '查看了剧情日志';

  @override
  String get toolLogsReading => '正在查看剧情日志';

  @override
  String get toolCastList => '查看了角色列表';

  @override
  String get toolCastListing => '正在查看角色列表';

  @override
  String get toolScriptRead => '读取了剧本';

  @override
  String get toolScriptReading => '正在读取剧本';

  @override
  String get toolInstructionsRead => '读取了说明';

  @override
  String get toolInstructionsReading => '正在读取说明';

  @override
  String get toolAnchorsList => '查看了锚点';

  @override
  String get toolAnchorsListing => '正在查看锚点';

  @override
  String get toolAnchorsSet => '设定了锚点';

  @override
  String get toolAnchorsSetting => '正在设定锚点';

  @override
  String get toolAnchorsDelete => '删除了锚点';

  @override
  String get toolAnchorsDeleting => '正在删除锚点';

  @override
  String get toolReferenceViewed => '查看了图片';

  @override
  String get toolReferenceViewing => '正在查看图片';

  @override
  String get toolMediaRead => '读取了媒体设置';

  @override
  String get toolMediaReading => '正在读取媒体设置';

  @override
  String get toolMediaUpdated => '更新了媒体设置';

  @override
  String get toolPersonaUpdating => '正在更新人设';

  @override
  String get toolPersonaUpdated => '已更新人设';

  @override
  String get toolPersonaReading => '正在读取人设';

  @override
  String get toolPersonaRead => '读取了人设';

  @override
  String get toolMemoryRead => '查看了记忆';

  @override
  String get toolMemoryReading => '正在查看记忆';

  @override
  String get toolMemoryUpdated => '已更新记忆';

  @override
  String get toolMemoryUpdating => '正在更新记忆';

  @override
  String get toolMediaUpdating => '正在更新媒体设置';

  @override
  String get toolSourcesRead => '读取了信息源';

  @override
  String get toolSourcesReading => '正在读取信息源';

  @override
  String get toolSourcesUpdated => '已更新信息源';

  @override
  String get toolSourcesUpdating => '正在更新信息源';

  @override
  String get toolSourcesRemoved => '已删除信息源';

  @override
  String get toolSourcesRemoving => '正在删除信息源';

  @override
  String get toolStoryArchived => '故事已归档';

  @override
  String get toolStoryArchiving => '正在归档故事';

  @override
  String get toolCommand => '执行了命令';

  @override
  String get toolCommandRunning => '正在执行命令';

  @override
  String get toolReadFile => '读取了文件';

  @override
  String get toolFileReading => '正在读取文件';

  @override
  String get toolWriteFile => '写入了文件';

  @override
  String get toolFileWriting => '正在写入文件';

  @override
  String get toolEditFile => '编辑了文件';

  @override
  String get toolFileEditing => '正在编辑文件';

  @override
  String get toolSearchFiles => '搜索了文件';

  @override
  String get toolFilesSearching => '正在搜索文件';

  @override
  String get toolWebSearch => '搜索了网页';

  @override
  String get toolWebSearching => '正在搜索网页';

  @override
  String get toolReadWeb => '读取了网页';

  @override
  String get toolWebReading => '正在读取网页';

  @override
  String get toolAgent => '委派了子 Agent';

  @override
  String get toolAgentDelegating => '正在委派子 Agent';

  @override
  String get toolAgentsListed => '查看了 Agent 列表';

  @override
  String get toolAgentsListing => '正在查看 Agent 列表';

  @override
  String toolReferenceImages(int count) {
    return '$count 张参考图';
  }

  @override
  String get toolArguments => '参数';

  @override
  String get toolOutput => '输出';

  @override
  String get toolStderr => '错误输出';

  @override
  String toolExitCode(int code) {
    return '退出码 $code';
  }

  @override
  String toolTargetInLocation(String target, String location) {
    return '$target · 位于 $location';
  }

  @override
  String get toolTimedOut => '已超时';

  @override
  String get yesterday => '昨天';

  @override
  String reportProgress(String name) {
    return '$name 提供了新的任务进展';
  }

  @override
  String get interrupted => '已中断';

  @override
  String get messagePlaceholder => '输入消息…';

  @override
  String get attach => '附件';

  @override
  String get attachImage => '添加图片';

  @override
  String get selectModel => '选择模型';

  @override
  String get switchModel => '切换模型';

  @override
  String get modelsLoading => '正在加载模型…';

  @override
  String get loadingConversation => '正在载入会话';

  @override
  String get inSyncWithDaemon => '已与 Daemon 同步';

  @override
  String get catchingUp => '正在追赶 Daemon';

  @override
  String get daemonOffline => 'Daemon 离线';

  @override
  String get connectingToDaemon => '正在连接 Daemon';

  @override
  String get noModelsHint => '请先在设置中添加 provider 和模型，再发送消息。';

  @override
  String get configureModels => '配置模型';

  @override
  String get composerHint => 'Ctrl/⌘+Enter 发送，Enter 换行';

  @override
  String get interrupt => '中断';

  @override
  String get send => '发送';

  @override
  String get stop => '停止';

  @override
  String get storyArchived => '故事已被 Agent 归档';

  @override
  String get generateStory => '开始生成故事';

  @override
  String get continueStory => '继续';

  @override
  String get filterModels => '筛选模型';

  @override
  String get noModelsConfigured => '未配置模型';

  @override
  String get noMatchingModel => '没有匹配的模型';

  @override
  String get thinkingEffort => '思考强度';

  @override
  String get thinkingEffortDefault => '默认';

  @override
  String get thinkingEffortDefaultHint => '跟随模型默认档位';

  @override
  String get thinkingEffortsHint => '该模型接受的档位；全不选则跟随模型默认。';

  @override
  String get effortLow => '低';

  @override
  String get effortMedium => '中';

  @override
  String get effortHigh => '高';

  @override
  String get effortXHigh => '极高';

  @override
  String get effortMax => '最高';

  @override
  String get effortLowHint => '轻量思考';

  @override
  String get effortMediumHint => '均衡思考';

  @override
  String get effortHighHint => '增强思考';

  @override
  String get effortXHighHint => '更深思考';

  @override
  String get effortMaxHint => '深度思考';

  @override
  String inboxTitle(int count) {
    return '收件箱（$count）';
  }

  @override
  String get inboxHint => '输入框为空时按 ↑ 取回最新一条';

  @override
  String inboxEarlier(int count) {
    return '… 还有 $count 条更早';
  }

  @override
  String get newAgentBlurb => '第一条消息会创建 Agent，名字会自动生成。';

  @override
  String get newAgentPlaceholder => '输入消息以创建新 Agent…';

  @override
  String get noModels => '没有模型';

  @override
  String oneModelNamed(String name) {
    return '1 个模型：$name';
  }

  @override
  String manyModelsNamed(int count, String names) {
    return '$count 个模型：$names';
  }

  @override
  String get unknownCommand => '未知命令。输入 /help 查看命令列表。';

  @override
  String commandNeedsAgent(String name) {
    return '/$name 需要一个 Agent。请先发送一条消息创建一个。';
  }

  @override
  String reloadFailed(String error) {
    return '/reload 失败：$error';
  }

  @override
  String reloadedConfig(String summary) {
    return '已重新加载 config.json：$summary';
  }

  @override
  String agentStartFailed(String error) {
    return '无法启动 Agent：$error';
  }

  @override
  String get agentUnnamed => 'Daemon 没有返回 Agent 名称';

  @override
  String get saveUnnamed => 'Daemon 没有返回存档';

  @override
  String get makeChoice => '做出选择';

  @override
  String get choiceSkipped => '已跳过';

  @override
  String get choiceCancelled => '已取消';

  @override
  String questionCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count 个问题',
    );
    return '$_temp0';
  }

  @override
  String get sending => '发送中…';

  @override
  String get answer => '回答';

  @override
  String get next => '下一步';

  @override
  String get back => '上一步';

  @override
  String get otherAnswer => '其他回答…';

  @override
  String get saving => '保存中…';

  @override
  String get save => '保存';

  @override
  String get model => '模型';

  @override
  String get referenceImages => '参考图片';

  @override
  String get attachment => '附件';

  @override
  String get preview => '预览';

  @override
  String get storyBlurb => '剧本都在这里。每个存档都是演绎它的叙述者，拥有自己的角色表和日志。';

  @override
  String get newSave => '新存档';

  @override
  String get newSaveBody => '选择这个叙述者使用的模型。';

  @override
  String get saveBlurb => '这个存档的角色与日志；剧本留在 Story 档案里。';

  @override
  String get continuePlaying => '继续游玩';

  @override
  String get savesTab => '存档';

  @override
  String get savesHint => '右键或长按存档可以删除。';

  @override
  String get noSavesYet => '还没有存档，创建一个开始游玩。';

  @override
  String get deleteSave => '删除存档';

  @override
  String get deleteSaveTitle => '删除这个存档？';

  @override
  String get deleteSaveBody => '这个存档的角色表、日志和对话会被删除，且无法恢复；Story 与剧本保留。';

  @override
  String get media => '媒体生成';

  @override
  String get mediaOn => '已开启图片生成';

  @override
  String get mediaOff => '未开启图片生成';

  @override
  String get mediaFlow => '生成流程';

  @override
  String get storyDescription => '剧本与大纲';

  @override
  String get notChosen => '未选择';

  @override
  String get storyProfile => '故事档案';

  @override
  String get saveDetails => '存档详情';

  @override
  String get scriptTab => '剧本';

  @override
  String get castTab => '角色';

  @override
  String get logsTab => '日志';

  @override
  String get scriptFixedNote => '开始游玩后剧本固定；需要改动请另写一个新故事。';

  @override
  String get noScriptYet => '还没有写剧本。';

  @override
  String get logs => '故事日志';

  @override
  String get allScopes => '全部';

  @override
  String get storyLogScope => '故事';

  @override
  String get characterLogScope => '角色';

  @override
  String get searchLogs => '搜索日志…';

  @override
  String get allKinds => '全部类型';

  @override
  String get logKindChoice => '选择';

  @override
  String get logKindBeat => '剧情';

  @override
  String get logKindFact => '事实';

  @override
  String get logKindState => '状态';

  @override
  String get logKindNote => '备注';

  @override
  String get logSourceChoice => '自动记录';

  @override
  String get logSourceNarrator => '叙述者记录';

  @override
  String get logSourceUser => '你记录的';

  @override
  String get noLogsYet => '还没有记录。';

  @override
  String get loadOlder => '加载更早';

  @override
  String get cast => '角色';

  @override
  String get castHint => '角色由这个存档的叙述者随剧情维护；用户指定的角色与图像请在剧本与大纲中维护。';

  @override
  String get noCastYet => '还没有角色。';

  @override
  String get edit => '编辑';

  @override
  String get characterProfile => '角色档案';

  @override
  String get characterDetails => '角色详情';

  @override
  String get avatar => '头像';

  @override
  String get characterDetailsNote => '这张卡由叙述者随剧情维护。';

  @override
  String get persona => '人设';

  @override
  String get noReferenceImages => '暂无参考图片。';

  @override
  String get agentSelf => '人设';

  @override
  String get agentSelfNote => '这是 Agent 自己维护的公开资料、人设与长期记忆。对话中的工具写入，这里只读。';

  @override
  String get noProfile => '还没有公开资料。';

  @override
  String get longTermMemory => '长期记忆';

  @override
  String get noMemories => '还没有长期记忆。';

  @override
  String get noPersona => '还没有写下自己的人设。';

  @override
  String get appearance => '外观';

  @override
  String get appearanceDescription => '选择 Ride 在此设备上的外观。';

  @override
  String get colorTheme => '颜色主题';

  @override
  String get colorThemeDescription => '跟随系统外观，或固定为浅色/深色模式。';

  @override
  String get followSystem => '跟随系统';

  @override
  String get themeLight => '浅色';

  @override
  String get themeDark => '深色';

  @override
  String get language => '语言';

  @override
  String get languageDescription => '跟随系统语言，或为 Ride 指定语言。';

  @override
  String get languageEnglish => 'English';

  @override
  String get languageChinese => '中文';

  @override
  String get mediaSettingsDescription =>
      '为 Agent 配置一套媒体生成流程；当你在对话中要求生成图片或其他媒体时，它们会按这里执行。';

  @override
  String get mediaSettingsNote => 'Agent 和故事会在你要求生成媒体时读取这里；这是工作区唯一的媒体设置。';

  @override
  String get mediaFlowHint => '命令或端点、模型、输出路径，以及生成结果如何导入…';

  @override
  String get mediaFlowRequired => '开启媒体生成前必须填写流程。';

  @override
  String get models => '模型';

  @override
  String get modelsDescription => '配置模型服务商，以及此工作区中 Agent 可运行的模型。';

  @override
  String get addProvider => '+ 添加服务商';

  @override
  String get loadingModelConfig => '正在加载模型配置…';

  @override
  String get noProviders => '尚未配置模型服务商。';

  @override
  String get mcpServers => 'MCP 服务器';

  @override
  String get mcpDescription =>
      '连接 Model Context Protocol 服务器。保存配置后，其工具会加入顶层 Agent 的可用工具。';

  @override
  String get addMcpServer => '+ 添加服务器';

  @override
  String get noMcpServers => '尚未配置 MCP 服务器。';

  @override
  String get mcpServerName => '服务器名称';

  @override
  String get mcpServerNameHint => '例如 filesystem';

  @override
  String get mcpTransport => '传输方式';

  @override
  String get mcpStdio => 'stdio（本地进程）';

  @override
  String get mcpHttp => 'HTTP（远程）';

  @override
  String get mcpCommand => '命令';

  @override
  String get mcpCommandHint => '例如 npx';

  @override
  String get mcpArgs => '参数';

  @override
  String get mcpArgsHint => '每行一个参数';

  @override
  String get mcpEnv => '环境变量';

  @override
  String get mcpEnvHint => '每行一个 KEY=VALUE';

  @override
  String get mcpUrl => 'URL';

  @override
  String get mcpUrlHint => 'https://example.com/mcp';

  @override
  String get mcpHeaders => '请求头';

  @override
  String get mcpHeadersHint => '每行一个 Name: value';

  @override
  String get mcpEnabled => '启用';

  @override
  String get mcpDisabled => '已停用';

  @override
  String get toolMcp => 'MCP 工具';

  @override
  String get toolMcpRunning => '正在调用 MCP 工具';

  @override
  String get untitledMcpServer => '未命名服务器';

  @override
  String get deleteMcpServer => '删除服务器';

  @override
  String get mcpServerNameRequired => '每个 MCP 服务器都必须有名称。';

  @override
  String mcpServerNameDuplicate(String name) {
    return 'MCP 服务器名称 `$name` 重复。';
  }

  @override
  String mcpCommandRequired(String name) {
    return 'MCP 服务器 `$name` 需要命令。';
  }

  @override
  String mcpUrlRequired(String name) {
    return 'MCP 服务器 `$name` 需要 URL。';
  }

  @override
  String mcpUrlScheme(String name) {
    return 'MCP 服务器 `$name` 需要 http 或 https URL。';
  }

  @override
  String mcpBadLine(String name, String line) {
    return 'MCP 服务器 `$name` 有一行格式不对：`$line`。';
  }

  @override
  String mcpKeyDuplicate(String name, String key) {
    return 'MCP 服务器 `$name` 重复了 `$key`。';
  }

  @override
  String saveFailed(String error) {
    return '保存失败：$error';
  }

  @override
  String loadFailed(String error) {
    return '加载配置失败：$error';
  }

  @override
  String savedConfig(String summary) {
    return '已保存 config.json：$summary';
  }

  @override
  String get providerNameRequired => '每个服务商都必须有名称。';

  @override
  String providerNameDuplicate(String name) {
    return '服务商名称 `$name` 重复。';
  }

  @override
  String providerBaseUrlRequired(String name) {
    return '服务商 `$name` 必须填写 Base URL。';
  }

  @override
  String modelNameRequired(String provider) {
    return '服务商 `$provider` 中的每个模型都必须有名称。';
  }

  @override
  String modelNameDuplicate(String name) {
    return '模型名称 `$name` 重复。';
  }

  @override
  String contextWindowField(String name) {
    return '`$name` 的上下文窗口';
  }

  @override
  String maxOutputField(String name) {
    return '`$name` 的最大输出 tokens';
  }

  @override
  String invalidPositiveInteger(String field, String value) {
    return '$field 无效：`$value`（应为正整数）。';
  }

  @override
  String invalidGreaterThanZero(String field) {
    return '$field 无效：必须大于 0。';
  }

  @override
  String get untitledProvider => '未命名服务商';

  @override
  String get deleteProvider => '删除服务商';

  @override
  String modelsCount(int count) {
    return '模型（$count）';
  }

  @override
  String get addModel => '+ 添加模型';

  @override
  String get noModelsInProvider => '此服务商还没有添加模型。';

  @override
  String get untitledModel => '未命名模型';

  @override
  String get deleteModel => '删除模型';

  @override
  String get providerName => '服务商名称';

  @override
  String get providerNameHint => '例如 openai、anthropic';

  @override
  String get protocol => '协议';

  @override
  String get baseUrl => 'Base URL';

  @override
  String get apiKey => 'API Key';

  @override
  String get authHeader => '密钥请求头';

  @override
  String get apiKeyPlaceholder => 'API Key';

  @override
  String get hideApiKey => '隐藏 API Key';

  @override
  String get showApiKey => '显示 API Key';

  @override
  String get modelName => '模型名称';

  @override
  String get modelNameHint => '例如 gpt-5.4、claude-sonnet-4-5';

  @override
  String get upstreamId => '上游 ID（可选）';

  @override
  String get upstreamIdHint => '默认使用模型名称';

  @override
  String get contextWindow => '上下文窗口';

  @override
  String get contextWindowHint => '例如 200000';

  @override
  String get maxOutputTokens => '最大输出 tokens';

  @override
  String get maxOutputHint => '默认 8192';

  @override
  String get imageInput => '图片输入';

  @override
  String modelCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count 个模型',
    );
    return '$_temp0';
  }

  @override
  String ctxCount(String tokens) {
    return '$tokens 上下文';
  }

  @override
  String outCount(String tokens) {
    return '$tokens 输出';
  }

  @override
  String get vision => '视觉';

  @override
  String get storyDecisions => '故事节点';

  @override
  String get rewindStory => '回退故事节点';

  @override
  String get rewindStoryWarning => '回退会丢弃该节点之后的剧情与日志，且无法撤销。';

  @override
  String get rewindStoryStart => '故事开始之前';

  @override
  String get rewindStoryStartNote => '清空本次游玩，从第一个场景重新开始。';

  @override
  String get exportStory => '导出故事';

  @override
  String get exportAgent => '导出 Agent';

  @override
  String get exportDone => '导出完成';

  @override
  String get importDone => '导入完成';

  @override
  String bundleSavedTo(String path) {
    return '已保存到 $path';
  }

  @override
  String get attachmentSave => '保存附件';

  @override
  String attachmentSavedTo(String path) {
    return '已保存到 $path';
  }

  @override
  String get attachmentDownloadFailed => '无法从 daemon 获取附件。';

  @override
  String importedStory(String name, int saves, int media) {
    return '已导入故事 $name：$saves 个存档，$media 个媒体文件。';
  }

  @override
  String importedAgent(String name, int agents, int media) {
    return '已导入 Agent $name：$agents 个 Agent，$media 个媒体文件。';
  }

  @override
  String bundleWarnings(String warnings) {
    return '警告：\n$warnings';
  }

  @override
  String get storyAdvancing => '故事推进';

  @override
  String mediaFlowTooLong(int max) {
    return '媒体生成流程最多 $max 个字符';
  }

  @override
  String backgroundTasks(int count) {
    return '后台任务 $count';
  }

  @override
  String get backgroundTasksTitle => '后台任务';

  @override
  String get backgroundTasksEmpty => '没有正在运行的后台任务。';

  @override
  String get backToParentAgent => '返回上级 Agent';
}
