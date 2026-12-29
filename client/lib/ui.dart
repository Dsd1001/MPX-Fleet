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
              : fleet.signedIn.isEmpty
                  ? LoginPage(fleet: fleet)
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

// --- signing in ---

class LoginPage extends StatefulWidget {
  const LoginPage({super.key, required this.fleet});
  final Fleet fleet;
  @override
  State<LoginPage> createState() => _LoginPageState();
}

class _LoginPageState extends State<LoginPage> {
  late final _panel = TextEditingController(text: widget.fleet.panel);
  final _account = TextEditingController(), _password = TextEditingController(), _invite = TextEditingController(), _link = TextEditingController();
  bool _byLink = false, _new = false, _busy = false, _hidden = true;
  String _error = '';

  @override
  void dispose() {
    for (final c in [_panel, _account, _password, _invite, _link]) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _go() async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = '';
    });
    try {
      await widget.fleet.run(_byLink ? 'link' : _new ? 'register' : 'login', _byLink ? {'link': _link.text} : {'panel': _panel.text, 'account': _account.text.trim(), 'password': _password.text, if (_new) 'invite': _invite.text.trim()});
      TextInput.finishAutofillContext();
      await widget.fleet.run('connect');
    } on CoreError catch (e) {
      if (mounted) setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Widget _field(TextEditingController c, String label, {String? hint, bool secret = false, List<String>? autofill, TextInputType? type, bool last = false}) => Padding(
        padding: const EdgeInsets.only(bottom: 14),
        child: TextField(
          key: ValueKey(label),
          controller: c,
          enabled: !_busy,
          obscureText: secret && _hidden,
          autocorrect: false,
          enableSuggestions: false,
          autofillHints: autofill,
          keyboardType: type,
          textInputAction: last ? TextInputAction.go : TextInputAction.next,
          onSubmitted: last ? (_) => _go() : null,
          decoration: InputDecoration(labelText: label, hintText: hint, suffixIcon: secret ? IconButton(tooltip: _hidden ? '显示' : '隐藏', icon: Icon(_hidden ? Icons.visibility_outlined : Icons.visibility_off_outlined), onPressed: () => setState(() => _hidden = !_hidden)) : null),
        ),
      );

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Page(children: [
      const SizedBox(height: 36),
      Icon(Icons.hub_outlined, size: 52, color: t.colorScheme.primary),
      const SizedBox(height: 10),
      Text(appName, textAlign: TextAlign.center, style: t.textTheme.headlineSmall?.copyWith(fontWeight: FontWeight.w700)),
      const SizedBox(height: 28),
      SegmentedButton<bool>(
        showSelectedIcon: false,
        segments: const [ButtonSegment(value: false, label: Text('账号登录')), ButtonSegment(value: true, label: Text('个人链接'))],
        selected: {_byLink},
        onSelectionChanged: _busy ? null : (s) => setState(() {
              _byLink = s.first;
              _error = '';
            }),
      ),
      const SizedBox(height: 20),
      if (widget.fleet.problem.isNotEmpty && _error.isEmpty) Note(widget.fleet.problem),
      if (_error.isNotEmpty) Note(_error, color: t.colorScheme.error, icon: Icons.error_outline),
      if (_byLink) ...[
        _field(_link, '个人链接', hint: 'https://…/api/v1/mpx/link/…', type: TextInputType.url, last: true),
        const Padding(padding: EdgeInsets.only(bottom: 14), child: Text('在面板网页的个人中心复制，或向管理员索取。它等同于密码，不要发给别人。')),
      ] else
        AutofillGroup(
          child: Column(children: [
            _field(_panel, '面板地址', hint: 'https://panel.example.com', type: TextInputType.url),
            _field(_account, '账号', hint: 'Xboard 面板请填邮箱', autofill: const [AutofillHints.username]),
            _field(_password, _new ? '设置密码（至少 8 位）' : '密码', secret: true, autofill: [_new ? AutofillHints.newPassword : AutofillHints.password], last: !_new),
            if (_new) _field(_invite, '邀请码', last: true),
          ]),
        ),
      FilledButton(onPressed: _busy ? null : _go, child: _busy ? const SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2)) : Text(_new && !_byLink ? '注册并连接' : '登录并连接')),
      if (!_byLink)
        TextButton(
          onPressed: _busy ? null : () => setState(() {
                _new = !_new;
                _error = '';
              }),
          child: Text(_new ? '已有账号，直接登录' : '有邀请码？注册新账号'),
        ),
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
        IconButton(tooltip: '刷新', icon: const Icon(Icons.refresh), onPressed: () => attempt(context, () => fleet.run('refresh'), done: '已刷新')),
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
          final state = fleet.account, byAccount = fleet.signedIn == 'account';
          return Page(title: '设置', children: [
            _group('账号', [
              ListTile(leading: const Icon(Icons.person_outline), title: Text('${state?['name'] ?? ''}'), subtitle: Text(fleet.panel)),
              if (byAccount && fleet.has('devices')) ListTile(leading: const Icon(Icons.devices_outlined), title: const Text('已登录的设备'), trailing: const Icon(Icons.chevron_right), onTap: () => _open(DevicesPage(fleet: fleet))),
              if (byAccount && fleet.has('link')) ListTile(leading: const Icon(Icons.link), title: const Text('个人链接'), trailing: const Icon(Icons.chevron_right), onTap: _link),
              if (byAccount && fleet.has('password')) ListTile(leading: const Icon(Icons.lock_outline), title: const Text('修改密码'), trailing: const Icon(Icons.chevron_right), onTap: _password),
              ListTile(leading: const Icon(Icons.logout), title: const Text('退出登录'), onTap: _logout),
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

  Future<void> _logout() async {
    if (!await sure(context, '退出登录？', '这台设备上的隧道会断开。', '退出') || !mounted) return;
    Navigator.pop(context);
    await fleet.run('logout');
  }

  Future<void> _link() async {
    final r = await attempt(context, () => fleet.run('my_link'));
    if (r == null || !mounted) return;
    var url = (r as Map)['url'] as String;
    await showDialog<void>(
      context: context,
      builder: (context) => StatefulBuilder(
        builder: (context, set) => AlertDialog(
          title: const Text('个人链接'),
          content: Column(mainAxisSize: MainAxisSize.min, children: [
            SelectableText(url, style: Theme.of(context).textTheme.bodySmall),
            const SizedBox(height: 12),
            const Text('不想在另一台设备上输密码时，用它登录。它等同于密码，不要发给别人。'),
          ]),
          actions: [
            TextButton(
              onPressed: () async {
                if (!await sure(context, '重置个人链接？', '旧链接马上失效，用它登录的设备要换成新的链接。', '重置') || !context.mounted) return;
                final n = await attempt(context, () => fleet.run('reset_link'), done: '已重置');
                if (n != null && context.mounted) set(() => url = (n as Map)['url'] as String);
              },
              child: const Text('重置'),
            ),
            FilledButton(onPressed: () => copy(context, url, '已复制'), child: const Text('复制')),
          ],
        ),
      ),
    );
  }

  Future<void> _password() async {
    final old = TextEditingController(), next = TextEditingController();
    final ok = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('修改密码'),
        content: Column(mainAxisSize: MainAxisSize.min, children: [
          TextField(controller: old, obscureText: true, autofocus: true, decoration: const InputDecoration(labelText: '现在的密码')),
          const SizedBox(height: 12),
          TextField(controller: next, obscureText: true, decoration: const InputDecoration(labelText: '新密码（至少 8 位）')),
        ]),
        actions: [
          TextButton(onPressed: () => Navigator.pop(context), child: const Text('取消')),
          FilledButton(
            onPressed: () async {
              if (await attempt(context, () async => (await fleet.run('password', {'password': old.text, 'new': next.text})) ?? true) != null && context.mounted) Navigator.pop(context, true);
            },
            child: const Text('修改'),
          ),
        ],
      ),
    );
    if (ok == true && mounted) say(context, '密码已修改');
  }
}

class DevicesPage extends StatefulWidget {
  const DevicesPage({super.key, required this.fleet});
  final Fleet fleet;
  @override
  State<DevicesPage> createState() => _DevicesPageState();
}

class _DevicesPageState extends State<DevicesPage> {
  Map<String, dynamic>? _data;
  String _error = '';

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  Future<void> _load() async {
    try {
      final d = await widget.fleet.run('devices') as Map<String, dynamic>;
      if (mounted) setState(() => _data = d);
    } on CoreError catch (e) {
      if (mounted) setState(() => _error = e.message);
    }
  }

  @override
  Widget build(BuildContext context) {
    final d = _data;
    final devices = (d?['devices'] as List? ?? const []).cast<Map<String, dynamic>>(), limit = d?['limit'] as int? ?? 0;
    return Page(title: '已登录的设备', children: [
      if (d == null) Padding(padding: const EdgeInsets.all(32), child: Center(child: _error.isEmpty ? const CircularProgressIndicator() : Text(_error))),
      if (d != null) ...[
        Padding(padding: const EdgeInsets.fromLTRB(4, 0, 4, 12), child: Text(limit > 0 ? '${devices.length} / $limit 台' : '${devices.length} 台')),
        Card(
          clipBehavior: Clip.antiAlias,
          child: Column(children: [
            for (final x in devices)
              ListTile(
                leading: Icon(switch (x['platform']) { 'android' || 'ios' => Icons.smartphone, 'linux' => Icons.dns_outlined, _ => Icons.computer }),
                title: Text('${x['name']}'),
                subtitle: Text(x['current'] == true ? '这台设备' : '最近使用 ${DateTime.fromMillisecondsSinceEpoch((x['last_seen'] as int) * 1000).toString().substring(0, 16)}'),
                trailing: x['current'] == true
                    ? null
                    : IconButton(
                        tooltip: '移除',
                        icon: const Icon(Icons.delete_outline),
                        onPressed: () async {
                          if (!await sure(context, '移除“${x['name']}”？', '它会马上断开，要重新登录才能再用。', '移除') || !context.mounted) return;
                          await attempt(context, () => widget.fleet.run('remove_device', {'device': x['id']}), done: '已移除');
                          await _load();
                        },
                      ),
              ),
          ]),
        ),
      ],
    ]);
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
