import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:url_launcher/url_launcher.dart';

import 'core.dart';
import 'system.dart';

const _green = Color(0xFF1F9D62), _amber = Color(0xFFD08700);

/// Android's bars show the page behind them, with icons that can be seen on it.
SystemUiOverlayStyle _bars(Brightness b) {
  final icons = b == Brightness.light ? Brightness.dark : Brightness.light;
  return SystemUiOverlayStyle(statusBarColor: Colors.transparent, statusBarIconBrightness: icons, statusBarBrightness: b, systemNavigationBarColor: Colors.transparent, systemNavigationBarIconBrightness: icons, systemNavigationBarContrastEnforced: false);
}

ThemeData _theme(Brightness b) {
  final scheme = ColorScheme.fromSeed(seedColor: const Color(0xFF2563EB), brightness: b);
  final base = ThemeData(colorScheme: scheme, fontFamily: Platform.isWindows ? 'Microsoft YaHei UI' : null, fontFamilyFallback: const ['PingFang SC', 'Noto Sans SC', 'sans-serif']);
  final shape = RoundedRectangleBorder(borderRadius: BorderRadius.circular(12));
  return base.copyWith(
    scaffoldBackgroundColor: b == Brightness.light ? const Color(0xFFF6F7F9) : const Color(0xFF111418),
    appBarTheme: AppBarTheme(backgroundColor: Colors.transparent, scrolledUnderElevation: 0, systemOverlayStyle: _bars(b)),
    cardTheme: CardThemeData(elevation: 0, margin: EdgeInsets.zero, color: b == Brightness.light ? Colors.white : const Color(0xFF1B1F25), shape: shape),
    filledButtonTheme: FilledButtonThemeData(style: FilledButton.styleFrom(minimumSize: const Size(64, 48), shape: shape)),
    outlinedButtonTheme: OutlinedButtonThemeData(style: OutlinedButton.styleFrom(minimumSize: const Size(64, 48), shape: shape)),
    inputDecorationTheme: InputDecorationTheme(border: OutlineInputBorder(borderRadius: BorderRadius.circular(12))),
    snackBarTheme: SnackBarThemeData(behavior: SnackBarBehavior.floating, shape: shape),
  );
}

class FleetApp extends StatelessWidget {
  const FleetApp({super.key, required this.fleet, required this.background});
  final Fleet fleet;
  final Background background;
  @override
  Widget build(BuildContext context) => MaterialApp(
        title: appName,
        debugShowCheckedModeBanner: false,
        theme: _theme(Brightness.light),
        darkTheme: _theme(Brightness.dark),
        builder: (context, child) => AnnotatedRegion(value: _bars(Theme.of(context).brightness), child: child!),
        home: ListenableBuilder(
          listenable: fleet,
          builder: (context, _) => !fleet.ready
              ? Scaffold(body: Center(child: fleet.logs.isEmpty ? const CircularProgressIndicator() : Padding(padding: const EdgeInsets.all(24), child: Text(fleet.logs.last))))
              : !fleet.subscribed
                  ? SubscribePage(fleet: fleet)
                  : HomePage(fleet: fleet, background: background),
        ),
      );
}

void say(BuildContext context, String text) => ScaffoldMessenger.of(context)
  ..hideCurrentSnackBar()
  ..showSnackBar(SnackBar(content: Text(text), duration: const Duration(seconds: 3)));

/// Runs something the core does and tells what went wrong.
Future<T?> attempt<T>(BuildContext context, Future<T> Function() what, {String? done}) async {
  try {
    final r = await what();
    if (done != null && context.mounted) say(context, done);
    return r;
  } on CoreError catch (e) {
    if (context.mounted) say(context, e.message);
  } on PlatformException catch (e) {
    if (context.mounted) say(context, e.message ?? '没有成功');
  }
  return null;
}

Future<void> copy(BuildContext context, String text, String done) async {
  await Clipboard.setData(ClipboardData(text: text));
  if (context.mounted) say(context, done);
}

Future<bool> sure(BuildContext context, String title, String text, String yes) async =>
    await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(title: Text(title), content: Text(text), actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('取消')),
        FilledButton(onPressed: () => Navigator.pop(context, true), child: Text(yes)),
      ]),
    ) ??
    false;

class Page extends StatelessWidget {
  const Page({super.key, required this.children, this.title, this.actions});
  final List<Widget> children;
  final String? title;
  final List<Widget>? actions;
  @override
  Widget build(BuildContext context) => Scaffold(
        appBar: title == null ? null : AppBar(title: Text(title!), actions: actions),
        body: SafeArea(
          child: Align(
            alignment: Alignment.topCenter,
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 560),
              child: ListView(padding: const EdgeInsets.fromLTRB(16, 8, 16, 24), children: children),
            ),
          ),
        ),
      );
}

class Note extends StatelessWidget {
  const Note(this.text, {super.key, this.color = _amber, this.icon = Icons.info_outline, this.onTap});
  final String text;
  final Color color;
  final IconData icon;
  final VoidCallback? onTap;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(bottom: 12),
        child: Material(
          color: color.withValues(alpha: .12),
          borderRadius: BorderRadius.circular(12),
          child: InkWell(
            borderRadius: BorderRadius.circular(12),
            onTap: onTap,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Row(children: [Icon(icon, size: 20, color: color), const SizedBox(width: 10), Expanded(child: Text(text)), if (onTap != null) const Icon(Icons.chevron_right, size: 20)]),
            ),
          ),
        ),
      );
}

// --- the subscription ---

class SubscribePage extends StatefulWidget {
  const SubscribePage({super.key, required this.fleet, this.change = false});
  final Fleet fleet;

  /// There is one already, which another link takes the place of.
  final bool change;
  @override
  State<SubscribePage> createState() => _SubscribePageState();
}

class _SubscribePageState extends State<SubscribePage> {
  final _link = TextEditingController();
  bool _busy = false;
  String _error = '';

  @override
  void dispose() {
    _link.dispose();
    super.dispose();
  }

  Future<void> _go() async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = '';
    });
    try {
      await widget.fleet.run('subscribe', {'link': _link.text});
      if (!widget.change) {
        await widget.fleet.run('connect');
      } else if (mounted) {
        say(context, '已更换');
        Navigator.pop(context);
      }
    } on CoreError catch (e) {
      if (mounted) setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _paste() async {
    final text = (await Clipboard.getData(Clipboard.kTextPlain))?.text?.trim() ?? '';
    if (!mounted) return;
    if (text.isEmpty) return say(context, '还没有复制链接');
    _link.text = text;
  }

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Page(title: widget.change ? '更换订阅' : null, children: [
      if (!widget.change) ...[
        const SizedBox(height: 56),
        Icon(Icons.hub_outlined, size: 52, color: t.colorScheme.primary),
        const SizedBox(height: 10),
        Text(appName, textAlign: TextAlign.center, style: t.textTheme.headlineSmall?.copyWith(fontWeight: FontWeight.w700)),
        const SizedBox(height: 28),
      ],
      const SizedBox(height: 8),
      if (!widget.change && widget.fleet.problem.isNotEmpty && _error.isEmpty) Note(widget.fleet.problem),
      if (_error.isNotEmpty) Note(_error, color: t.colorScheme.error, icon: Icons.error_outline),
      TextField(
        controller: _link,
        enabled: !_busy,
        autocorrect: false,
        enableSuggestions: false,
        keyboardType: TextInputType.url,
        textInputAction: TextInputAction.go,
        onSubmitted: (_) => _go(),
        decoration: InputDecoration(labelText: '订阅链接', hintText: 'https://…', suffixIcon: IconButton(tooltip: '粘贴', icon: const Icon(Icons.content_paste), onPressed: _busy ? null : _paste)),
      ),
      const Padding(padding: EdgeInsets.fromLTRB(4, 10, 4, 18), child: Text('在面板网页里复制，或向管理员索取。隧道和落地会自动同步。')),
      FilledButton(onPressed: _busy ? null : _go, child: _busy ? const SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2)) : Text(widget.change ? '更换' : '添加并连接')),
    ]);
  }
}

// --- the landings ---

class HomePage extends StatelessWidget {
  const HomePage({super.key, required this.fleet, required this.background});
  final Fleet fleet;
  final Background background;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    final a = fleet.account, update = fleet.update;
    return Page(
      title: fleet.panelName,
      actions: [
        IconButton(tooltip: '同步', icon: const Icon(Icons.refresh), onPressed: () => attempt(context, () => fleet.run('refresh'), done: '已同步')),
        IconButton(tooltip: '设置', icon: const Icon(Icons.settings_outlined), onPressed: () => Navigator.push(context, MaterialPageRoute<void>(builder: (_) => SettingsPage(fleet: fleet, background: background)))),
      ],
      children: [
        if (fleet.problem.isNotEmpty) Note('${fleet.problem}。正在使用上次的配置，会自动重试'),
        if (update != null) Note('有新版本 ${update['version']}，点这里下载', color: t.colorScheme.primary, icon: Icons.system_update_alt, onTap: () => launchUrl(Uri.parse(update['url'] as String), mode: LaunchMode.externalApplication)),
        _Switch(fleet),
        const SizedBox(height: 12),
        if (a != null) _AccountCard(a),
        for (final tunnel in fleet.tunnels) ...[
          Padding(
            padding: const EdgeInsets.fromLTRB(4, 20, 4, 8),
            child: Row(children: [
              Expanded(child: Text(tunnel.name, style: t.textTheme.titleSmall)),
              Text(_tunnelState(tunnel), style: t.textTheme.bodySmall),
            ]),
          ),
          if (tunnel.message.isNotEmpty) Note(tunnel.message),
          Card(
            clipBehavior: Clip.antiAlias,
            child: Column(children: [
              for (final (i, l) in tunnel.landings.indexed) ...[if (i > 0) const Divider(height: 1, indent: 16), _LandingTile(fleet, l)],
            ]),
          ),
        ],
        if (fleet.tunnels.isNotEmpty)
          Padding(padding: const EdgeInsets.fromLTRB(4, 16, 4, 0), child: Text('把软件里的服务器地址改成上面的 127.0.0.1 和端口，流量就会走隧道。', style: t.textTheme.bodySmall)),
      ],
    );
  }

  static String _tunnelState(Tunnel t) => switch (t.state) {
        'connected' => '${t.paths}/${t.relays} 条线路 · ${t.rtt.round()} ms',
        'connecting' => '正在连接',
        'reconnecting' => '正在重连',
        'error' => '没有启动',
        _ => '未连接',
      };
}

class _Switch extends StatelessWidget {
  const _Switch(this.fleet);
  final Fleet fleet;
  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    final color = fleet.connected ? _green : fleet.on ? _amber : t.colorScheme.outline;
    return Card(
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => attempt(context, () => fleet.run(fleet.on ? 'disconnect' : 'connect')),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 18, 12, 18),
          child: Row(children: [
            Container(width: 12, height: 12, decoration: BoxDecoration(color: color, shape: BoxShape.circle)),
            const SizedBox(width: 14),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(fleet.summary, style: t.textTheme.titleMedium?.copyWith(fontWeight: FontWeight.w600)),
                if (fleet.anyConnected) Text('↓ ${size(fleet.downSpeed)}/s   ↑ ${size(fleet.upSpeed)}/s', style: t.textTheme.bodySmall),
              ]),
            ),
            Switch(value: fleet.on, onChanged: (on) => attempt(context, () => fleet.run(on ? 'connect' : 'disconnect'))),
          ]),
        ),
      ),
    );
  }
}

class _AccountCard extends StatelessWidget {
  const _AccountCard(this.account);
  final Map<String, dynamic> account;
  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    final traffic = account['traffic'] as Map<String, dynamic>? ?? const {};
    final used = traffic['used'] as int? ?? 0, limit = traffic['limit'] as int? ?? 0, expires = account['expires_at'] as int? ?? 0;
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Row(children: [
            Expanded(child: Text('${account['name']}', overflow: TextOverflow.ellipsis)),
            Text(expires == 0 ? '长期有效' : '${DateTime.fromMillisecondsSinceEpoch(expires * 1000).toString().substring(0, 10)} 到期', style: t.textTheme.bodySmall),
          ]),
          const SizedBox(height: 10),
          if (limit > 0) ...[ClipRRect(borderRadius: BorderRadius.circular(4), child: LinearProgressIndicator(value: (used / limit).clamp(0, 1), minHeight: 6)), const SizedBox(height: 8)],
          Text(limit > 0 ? '流量 ${size(used)} / ${size(limit)}' : '流量 已用 ${size(used)}，不限量', style: t.textTheme.bodySmall),
        ]),
      ),
    );
  }
}

class _LandingTile extends StatelessWidget {
  const _LandingTile(this.fleet, this.landing);
  final Fleet fleet;
  final Landing landing;
  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return ListTile(
      contentPadding: const EdgeInsets.only(left: 16, right: 4),
      title: Text(landing.name),
      subtitle: landing.problem.isNotEmpty
          ? Text(landing.problem, style: TextStyle(color: t.colorScheme.error))
          : Text(landing.received + landing.sent == 0 ? landing.address : '${landing.address}   ↓ ${size(landing.received)}  ↑ ${size(landing.sent)}'),
      onTap: () => _port(context),
      trailing: IconButton(tooltip: '复制地址', icon: const Icon(Icons.copy_outlined, size: 20), onPressed: () => copy(context, landing.address, '已复制 ${landing.address}')),
    );
  }

  Future<void> _port(BuildContext context) async {
    final field = TextEditingController(text: '${landing.port}');
    final port = await showDialog<int>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(landing.name),
        content: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          TextField(controller: field, autofocus: true, keyboardType: TextInputType.number, inputFormatters: [FilteringTextInputFormatter.digitsOnly], decoration: const InputDecoration(labelText: '这台设备上的端口')),
          const SizedBox(height: 10),
          Text('面板设置的是 ${landing.panelPort}。端口被别的程序占用时，可以换成 1024-65535 之间的另一个。', style: Theme.of(context).textTheme.bodySmall),
        ]),
        actions: [
          if (landing.port != landing.panelPort) TextButton(onPressed: () => Navigator.pop(context, 0), child: const Text('恢复')),
          TextButton(onPressed: () => Navigator.pop(context), child: const Text('取消')),
          FilledButton(onPressed: () => Navigator.pop(context, int.tryParse(field.text) ?? -1), child: const Text('保存')),
        ],
      ),
    );
    if (port == null || !context.mounted) return;
    await attempt(context, () => fleet.run('port', {'tunnel': landing.tunnel.id, 'route': landing.route, 'port': port}), done: '已保存');
  }
}

// --- settings ---

class SettingsPage extends StatefulWidget {
  const SettingsPage({super.key, required this.fleet, required this.background});
  final Fleet fleet;
  final Background background;
  @override
  State<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends State<SettingsPage> with WidgetsBindingObserver {
  bool? _autostart, _unrestricted;
  Fleet get fleet => widget.fleet;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    unawaited(_load());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) unawaited(_load());
  }

  Future<void> _load() async {
    final a = await widget.background.autostart(), u = await widget.background.unrestricted();
    if (mounted) {
      setState(() {
        _autostart = a;
        _unrestricted = u;
      });
    }
  }

  void _open(Widget page) => unawaited(Navigator.push(context, MaterialPageRoute<void>(builder: (_) => page)));

  Widget _group(String title, List<Widget> tiles) => Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Padding(padding: const EdgeInsets.fromLTRB(4, 16, 4, 8), child: Text(title, style: Theme.of(context).textTheme.titleSmall)),
        Card(clipBehavior: Clip.antiAlias, child: Column(children: tiles)),
      ]);

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: fleet,
        builder: (context, _) {
          return Page(title: '设置', children: [
            _group('订阅', [
              ListTile(leading: const Icon(Icons.cloud_outlined), title: Text(fleet.panelName), subtitle: Text(fleet.site)),
              ListTile(leading: const Icon(Icons.link), title: const Text('更换订阅链接'), trailing: const Icon(Icons.chevron_right), onTap: () => _open(SubscribePage(fleet: fleet, change: true))),
              ListTile(leading: const Icon(Icons.delete_outline), title: const Text('删除订阅'), onTap: _remove),
            ]),
            _group('运行', [
              SwitchListTile(
                secondary: const Icon(Icons.power_settings_new),
                title: const Text('开机自动启动'),
                subtitle: const Text('按上次的状态，自动连接'),
                value: _autostart ?? false,
                onChanged: _autostart == null
                    ? null
                    : (on) async {
                        await attempt(context, () => widget.background.setAutostart(on));
                        await _load();
                      },
              ),
              if (_unrestricted == false)
                ListTile(leading: const Icon(Icons.battery_saver_outlined), title: const Text('允许后台运行'), subtitle: const Text('否则锁屏后，系统可能会断开隧道'), trailing: const Icon(Icons.chevron_right), onTap: () => attempt(context, widget.background.askUnrestricted)),
              ListTile(leading: const Icon(Icons.article_outlined), title: const Text('日志'), trailing: const Icon(Icons.chevron_right), onTap: () => _open(LogPage(fleet: fleet))),
            ]),
            _group('关于', [
              ListTile(
                leading: const Icon(Icons.info_outline),
                title: Text('$appName ${fleet.version}'),
                subtitle: const Text('开源软件，MIT 许可证'),
                onTap: () => launchUrl(Uri.parse('https://github.com/Dsd1001/mpx-fleet'), mode: LaunchMode.externalApplication),
              ),
              ListTile(leading: const Icon(Icons.description_outlined), title: const Text('开源许可'), onTap: () => showLicensePage(context: context, applicationName: appName, applicationVersion: fleet.version)),
            ]),
          ]);
        },
      );

  Future<void> _remove() async {
    if (!await sure(context, '删除订阅？', '这台设备上的隧道会断开。以后可以用订阅链接重新添加。', '删除') || !mounted) return;
    Navigator.pop(context);
    await fleet.run('unsubscribe');
  }
}

class LogPage extends StatelessWidget {
  const LogPage({super.key, required this.fleet});
  final Fleet fleet;
  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: fleet,
        builder: (context, _) => Page(
          title: '日志',
          actions: [IconButton(tooltip: '复制', icon: const Icon(Icons.copy_outlined), onPressed: () => copy(context, fleet.logs.join('\n'), '已复制，里面没有密码和密钥'))],
          children: [SelectableText(fleet.logs.isEmpty ? '还没有日志' : fleet.logs.reversed.join('\n'), style: const TextStyle(fontSize: 13, height: 1.7))],
        ),
      );
}
