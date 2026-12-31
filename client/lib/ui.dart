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
  final light = b == Brightness.light;
  final scheme = ColorScheme.fromSeed(seedColor: const Color(0xFF2563EB), brightness: b).copyWith(
    primary: light ? const Color(0xFF1F6FEB) : const Color(0xFF5B9BFF),
    onPrimary: Colors.white,
    secondaryContainer: light ? const Color(0xFFDCE8FD) : const Color(0xFF274472),
    surfaceContainer: light ? const Color(0xFFF4F4F5) : const Color(0xFF242529),
    surfaceContainerHigh: light ? Colors.white : const Color(0xFF2B2C30), // dialogs
    outlineVariant: light ? const Color(0xFFE4E4E7) : const Color(0xFF3A3B40),
    onSurfaceVariant: light ? const Color(0xFF6E6E76) : const Color(0xFFA5A6AD),
  );
  final base = ThemeData(colorScheme: scheme, fontFamily: Platform.isWindows ? 'Microsoft YaHei UI' : null, fontFamilyFallback: const ['PingFang SC', 'Noto Sans SC', 'sans-serif']);
  final shape = RoundedRectangleBorder(borderRadius: BorderRadius.circular(12));
  return base.copyWith(
    scaffoldBackgroundColor: b == Brightness.light ? Colors.white : const Color(0xFF1B1C1F),
    appBarTheme: AppBarTheme(backgroundColor: Colors.transparent, scrolledUnderElevation: 0, systemOverlayStyle: _bars(b)),
    dividerTheme: DividerThemeData(color: scheme.outlineVariant, thickness: 1),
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

// --- the pages ---

/// Room for the pages at the side and for tables. Phones get a bar below.
const _wideFrom = 680.0;
bool _wide(BuildContext context) => MediaQuery.sizeOf(context).width >= _wideFrom;

Color _muted(BuildContext context) => Theme.of(context).colorScheme.onSurfaceVariant;
TextStyle _small(BuildContext context) => TextStyle(fontSize: 12, color: _muted(context));
const _title = TextStyle(fontSize: 14, fontWeight: FontWeight.w600);
const _digits = [FontFeature.tabularFigures()];
const _flat = ButtonStyle(padding: WidgetStatePropertyAll(EdgeInsets.zero), minimumSize: WidgetStatePropertyAll(Size(40, 36)));

class _Dot extends StatelessWidget {
  const _Dot(this.color, [this.size = 8]);
  final Color color;
  final double size;
  @override
  Widget build(BuildContext context) => Container(width: size, height: size, decoration: BoxDecoration(color: color, shape: BoxShape.circle));
}

Color _lineColor(BuildContext context, Line l) => l.connected ? _green : l.connecting ? _amber : Theme.of(context).colorScheme.error;

const _pages = [('首页', Icons.home_outlined), ('线路', Icons.monitor_heart_outlined), ('日志', Icons.article_outlined), ('设置', Icons.tune)];

class HomePage extends StatefulWidget {
  const HomePage({super.key, required this.fleet, required this.background});
  final Fleet fleet;
  final Background background;
  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  int _page = 0;
  Fleet get fleet => widget.fleet;

  @override
  Widget build(BuildContext context) {
    final wide = _wide(context), side = wide ? 28.0 : 20.0;
    final content = Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
      Padding(padding: EdgeInsets.fromLTRB(side, wide ? 24 : 14, side, 14), child: SizedBox(height: 36, child: Row(children: _header(context)))),
      Expanded(
        child: ListView(key: PageStorageKey(_page), padding: EdgeInsets.fromLTRB(side, 0, side, 24), children: [
          if (fleet.problem.isNotEmpty) Note('${fleet.problem}。正在使用上次的配置，会自动重试'),
          switch (_page) {
            0 => _Overview(fleet),
            1 => _Lines(fleet),
            2 => SelectableText(fleet.logs.isEmpty ? '还没有日志' : fleet.logs.reversed.join('\n'), style: const TextStyle(fontSize: 13, height: 1.7)),
            _ => SettingsPage(fleet: fleet, background: widget.background),
          },
        ]),
      ),
    ]);
    if (!wide) {
      return Scaffold(
        body: SafeArea(bottom: false, child: content),
        bottomNavigationBar: NavigationBar(
          height: 64,
          selectedIndex: _page,
          onDestinationSelected: (i) => setState(() => _page = i),
          destinations: [for (final (name, icon) in _pages) NavigationDestination(icon: Icon(icon), label: name)],
        ),
      );
    }
    final t = Theme.of(context);
    return Scaffold(
      body: Row(children: [
        Container(
          width: 160,
          color: t.colorScheme.surfaceContainer,
          padding: const EdgeInsets.fromLTRB(10, 24, 10, 10),
          child: Column(children: [
            for (final (i, (name, icon)) in _pages.indexed)
              Padding(
                padding: const EdgeInsets.only(bottom: 2),
                child: Material(
                  color: i == _page ? t.colorScheme.onSurface.withValues(alpha: .09) : Colors.transparent,
                  borderRadius: BorderRadius.circular(8),
                  child: InkWell(
                    borderRadius: BorderRadius.circular(8),
                    onTap: () => setState(() => _page = i),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                      child: Row(children: [
                        Icon(icon, size: 18, color: i == _page ? t.colorScheme.onSurface : _muted(context)),
                        const SizedBox(width: 10),
                        Text(name, style: TextStyle(fontSize: 13, fontWeight: i == _page ? FontWeight.w600 : FontWeight.w400, color: i == _page ? t.colorScheme.onSurface : _muted(context))),
                      ]),
                    ),
                  ),
                ),
              ),
          ]),
        ),
        const VerticalDivider(width: 1),
        Expanded(child: SafeArea(child: content)),
      ]),
    );
  }

  List<Widget> _header(BuildContext context) {
    const style = TextStyle(fontSize: 20, fontWeight: FontWeight.w600);
    final small = ButtonStyle(minimumSize: const WidgetStatePropertyAll(Size(72, 36)), padding: const WidgetStatePropertyAll(EdgeInsets.symmetric(horizontal: 18)));
    if (_page == 0) {
      return [
        _Dot(fleet.connected ? _green : fleet.on ? _amber : Theme.of(context).colorScheme.outline, 10),
        const SizedBox(width: 10),
        Expanded(child: Text(fleet.summary, style: style, overflow: TextOverflow.ellipsis)),
        fleet.on
            ? OutlinedButton(style: small, onPressed: () => attempt(context, () => fleet.run('disconnect')), child: const Text('断开'))
            : FilledButton(style: small, onPressed: () => attempt(context, () => fleet.run('connect')), child: const Text('连接')),
      ];
    }
    return [
      Expanded(child: Text(_pages[_page].$1, style: style)),
      if (_page == 2) OutlinedButton(style: small, onPressed: fleet.logs.isEmpty ? null : () => copy(context, fleet.logs.join('\n'), '已复制，里面没有密码和密钥'), child: const Text('复制')),
    ];
  }
}

/// How a tunnel is doing: "8/8 在线".
class _Badge extends StatelessWidget {
  const _Badge(this.tunnel);
  final Tunnel tunnel;
  @override
  Widget build(BuildContext context) {
    final t = tunnel;
    if (t.state != 'connected') {
      final text = switch (t.state) { 'connecting' => '正在连接', 'reconnecting' => '正在重连', 'error' => '没有启动', _ => '未连接' };
      return Text(text, style: _small(context));
    }
    return Row(mainAxisSize: MainAxisSize.min, children: [
      _Dot(t.paths == t.relays ? _green : t.paths > 0 ? _amber : Theme.of(context).colorScheme.error),
      const SizedBox(width: 7),
      Text('${t.paths}/${t.relays} 在线', style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600, fontFeatures: _digits)),
    ]);
  }
}

class _Overview extends StatelessWidget {
  const _Overview(this.fleet);
  final Fleet fleet;

  @override
  Widget build(BuildContext context) {
    final update = fleet.update;
    const line = Divider(height: 36);
    return Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
      if (update != null) Note('有新版本 ${update['version']}，点这里下载', color: Theme.of(context).colorScheme.primary, icon: Icons.system_update_alt, onTap: () => launchUrl(Uri.parse(update['url'] as String), mode: LaunchMode.externalApplication)),
      if (fleet.account case final account?) Padding(padding: const EdgeInsets.only(bottom: 14), child: Text('${account['name']} · ${_account(account)}', style: _small(context))),
      Row(children: [_speed(context, '下载', fleet.downSpeed), _speed(context, '上传', fleet.upSpeed)]),
      line,
      for (final t in fleet.tunnels) ...[
        Row(children: [Expanded(child: Text(t.name, style: _title)), _Badge(t)]),
        const SizedBox(height: 8),
        if (t.message.isNotEmpty) Note(t.message),
        _grid(context, t),
        const SizedBox(height: 14),
      ],
      if (fleet.tunnels.isNotEmpty) const Divider(height: 22),
      Row(children: [
        const Expanded(child: Text('落地', style: _title)),
        TextButton(style: _flat, onPressed: () => attempt(context, () => fleet.run('refresh'), done: '已同步'), child: const Text('同步')),
      ]),
      if (fleet.tunnels.isEmpty)
        Padding(padding: const EdgeInsets.symmetric(vertical: 8), child: Text('还没有可以使用的落地', style: _small(context)))
      else ...[
        if (_wide(context)) const _LandingRow.header(),
        for (final t in fleet.tunnels)
          for (final l in t.landings) _LandingRow(fleet, l),
        Padding(padding: const EdgeInsets.only(top: 14), child: Text('把软件里的服务器地址改成 127.0.0.1 和上面的本地端口，流量就会走隧道。', style: _small(context))),
      ],
    ]);
  }

  Widget _speed(BuildContext context, String label, int bytes) {
    final [value, unit] = size(bytes).split(' ');
    return SizedBox(
      width: 160,
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Text(label, style: _small(context)),
        Row(crossAxisAlignment: CrossAxisAlignment.baseline, textBaseline: TextBaseline.alphabetic, children: [
          Text(value, style: const TextStyle(fontSize: 30, fontWeight: FontWeight.w600, height: 1.3, fontFeatures: _digits)),
          const SizedBox(width: 5),
          Text('$unit/s', style: TextStyle(fontSize: 13, color: _muted(context))),
        ]),
      ]),
    );
  }

  /// Every line with its delay, before there is a tunnel as well.
  Widget _grid(BuildContext context, Tunnel t) => LayoutBuilder(builder: (context, box) {
        final columns = box.maxWidth >= 480 ? 4 : 2, width = (box.maxWidth - 24 * (columns - 1)) / columns;
        final error = Theme.of(context).colorScheme.error;
        return Wrap(spacing: 24, runSpacing: 6, children: [
          for (var i = 0; i < t.relays; i++)
            SizedBox(
              width: width.floorToDouble(),
              height: 24,
              child: Row(children: [
                _Dot(i >= t.lines.length ? Theme.of(context).colorScheme.outlineVariant : _lineColor(context, t.lines[i]), 6),
                const SizedBox(width: 7),
                Expanded(child: Text('线路 ${i + 1}', style: const TextStyle(fontSize: 12), overflow: TextOverflow.ellipsis)),
                Text(i >= t.lines.length ? '—' : t.lines[i].delay, style: TextStyle(fontSize: 12, fontFeatures: _digits, color: i < t.lines.length && !t.lines[i].connected && !t.lines[i].connecting ? error : _muted(context))),
              ]),
            ),
        ]);
      });
}

/// "已用 12 GB / 100 GB · 2027-01-01 到期"
String _account(Map<String, dynamic> account) {
  final traffic = account['traffic'] as Map<String, dynamic>? ?? const {};
  final used = traffic['used'] as int? ?? 0, limit = traffic['limit'] as int? ?? 0, expires = account['expires_at'] as int? ?? 0;
  final until = expires == 0 ? '长期有效' : '${DateTime.fromMillisecondsSinceEpoch(expires * 1000).toString().substring(0, 10)} 到期';
  return '已用 ${size(used)}${limit > 0 ? ' / ${size(limit)}' : ''} · $until';
}

class _LandingRow extends StatelessWidget {
  const _LandingRow(Fleet this.fleet, Landing this.landing);
  const _LandingRow.header() : fleet = null, landing = null;
  final Fleet? fleet;
  final Landing? landing;

  static Widget _table(Widget toggle, Widget name, Widget port, Widget count, Widget used, Widget actions) => Row(children: [
        SizedBox(width: 52, child: Align(alignment: Alignment.centerLeft, child: toggle)),
        Expanded(child: name),
        SizedBox(width: 84, child: port),
        SizedBox(width: 60, child: count),
        SizedBox(width: 92, child: used),
        SizedBox(width: 80, child: Align(alignment: Alignment.centerRight, child: actions)),
      ]);

  @override
  Widget build(BuildContext context) {
    final fleet = this.fleet, l = landing, muted = _small(context);
    if (fleet == null || l == null) {
      return Column(children: [
        SizedBox(height: 28, child: _table(const SizedBox(), Text('名称', style: muted), Text('本地端口', style: muted), Text('连接', style: muted), Text('已用流量', style: muted), const SizedBox())),
        const Divider(height: 1),
      ]);
    }
    final wide = _wide(context), used = l.sent + l.received;
    final toggle = Semantics(
      label: '启用 ${l.name}',
      child: Transform.scale(
        scale: .7,
        alignment: Alignment.centerLeft,
        child: Switch(value: !l.off, onChanged: (on) => attempt(context, () => fleet.run('landing', {'tunnel': l.tunnel.id, 'route': l.route, 'on': on}))),
      ),
    );
    final name = Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisAlignment: MainAxisAlignment.center, children: [
      Text(l.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600, color: l.off ? _muted(context) : null)),
      if (l.problem.isNotEmpty)
        Text(l.problem, style: const TextStyle(fontSize: 12, color: _amber))
      else if (!wide)
        Text(used == 0 ? l.address : '${l.address} · ${size(used)}', style: muted)
      else if (fleet.tunnels.length > 1)
        Text(l.tunnel.name, style: muted),
    ]);
    final actions = Row(mainAxisSize: MainAxisSize.min, children: [
      IconButton(tooltip: '复制地址', visualDensity: VisualDensity.compact, icon: const Icon(Icons.copy_outlined, size: 18), onPressed: () => copy(context, l.address, '已复制 ${l.address}')),
      IconButton(tooltip: '修改端口', visualDensity: VisualDensity.compact, icon: const Icon(Icons.edit_outlined, size: 18), onPressed: () => _port(context, fleet, l)),
    ]);
    const cell = TextStyle(fontSize: 13, fontFeatures: _digits);
    return Column(children: [
      ConstrainedBox(
        constraints: BoxConstraints(minHeight: wide ? 48 : 60),
        child: wide
            ? _table(toggle, name, Text('${l.port}', style: cell), Text('${l.connections}', style: cell), Text(size(used), style: cell), actions)
            : Row(children: [SizedBox(width: 48, child: toggle), Expanded(child: name), actions]),
      ),
      const Divider(height: 1),
    ]);
  }

  Future<void> _port(BuildContext context, Fleet fleet, Landing landing) async {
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

// --- the lines ---

class _Lines extends StatefulWidget {
  const _Lines(this.fleet);
  final Fleet fleet;
  @override
  State<_Lines> createState() => _LinesState();
}

class _LinesState extends State<_Lines> {
  bool _details = false;

  static Widget _row(Widget name, Widget delay, Widget down, Widget up, Widget used, Widget again) => Row(children: [
        Expanded(flex: 5, child: name),
        Expanded(flex: 4, child: delay),
        Expanded(flex: 6, child: down),
        Expanded(flex: 6, child: up),
        Expanded(flex: 5, child: used),
        SizedBox(width: 40, child: Align(alignment: Alignment.centerRight, child: again)),
      ]);

  @override
  Widget build(BuildContext context) {
    final wide = _wide(context), muted = _small(context), error = Theme.of(context).colorScheme.error;
    final running = widget.fleet.tunnels.where((t) => t.lines.isNotEmpty);
    if (running.isEmpty) return Text('连接后显示每条线路', style: muted);
    const cell = TextStyle(fontSize: 13, fontFeatures: _digits);
    return Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
      for (final t in running) ...[
        Row(children: [Expanded(child: Text(t.name, style: _title)), _Badge(t)]),
        const SizedBox(height: 4),
        if (wide) SizedBox(height: 28, child: _row(Text('线路', style: muted), Text('延迟', style: muted), Text('下载', style: muted), Text('上传', style: muted), Text('已用流量', style: muted), Text('重连', style: muted))),
        const Divider(height: 1),
        for (final (i, l) in t.lines.indexed) ...[
          SizedBox(
            height: wide ? 44 : 56,
            child: () {
              final name = Row(children: [_Dot(_lineColor(context, l)), const SizedBox(width: 8), Text('线路 ${i + 1}', style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600))]);
              final delay = Text(l.delay, style: cell.copyWith(color: l.connected ? null : l.connecting ? _muted(context) : error), maxLines: 1, overflow: TextOverflow.ellipsis);
              final down = l.connected ? '${size(l.down)}/s' : '—', up = l.connected ? '${size(l.up)}/s' : '—';
              if (wide) return _row(name, delay, Text(down, style: cell), Text(up, style: cell), Text(size(l.sent + l.received), style: cell), Text('${l.reconnects}', style: cell));
              return Column(mainAxisAlignment: MainAxisAlignment.center, crossAxisAlignment: CrossAxisAlignment.start, children: [
                Row(children: [Expanded(child: name), delay]),
                const SizedBox(height: 3),
                Text('↓ $down   ↑ $up   已用 ${size(l.sent + l.received)}   重连 ${l.reconnects}', style: muted, maxLines: 1, overflow: TextOverflow.ellipsis),
              ]);
            }(),
          ),
          const Divider(height: 1),
        ],
        if (_details) ..._more(context, t),
        const SizedBox(height: 22),
      ],
      TextButton.icon(style: _flat, onPressed: () => setState(() => _details = !_details), icon: Icon(_details ? Icons.expand_more : Icons.chevron_right, size: 18), label: const Text('详细数据')),
    ]);
  }

  List<Widget> _more(BuildContext context, Tunnel t) {
    final d = t.details;
    final scheduler = switch (d['scheduler']) { 'auto' => '自动', 'aggregate' => '合并带宽', 'protect' => '优先稳定', 'weighted' => '按带宽分配', final other => '${other ?? '—'}' };
    return [
      for (final (name, value) in [
        ('调度方式', scheduler),
        ('当前连接', '${d['connections'] ?? 0}'),
        ('重传', '${d['retransmits'] ?? 0}'),
        ('等待确认', size(d['pending_bytes'] as int? ?? 0)),
        ('重排缓存', size(d['reorder_bytes'] as int? ?? 0)),
        ('重排峰值', size(d['reorder_peak'] as int? ?? 0)),
      ])
        SizedBox(height: 30, child: Row(children: [Expanded(child: Text(name, style: _small(context))), Text(value, style: const TextStyle(fontSize: 13, fontFeatures: _digits))])),
    ];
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
        Padding(padding: const EdgeInsets.fromLTRB(0, 14, 0, 8), child: Text(title, style: _title)),
        for (final t in tiles) ...[t, const Divider(height: 1)],
      ]);

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: fleet,
        builder: (context, _) {
          return Column(children: [
            _group('订阅', [
              ListTile(contentPadding: EdgeInsets.zero, leading: const Icon(Icons.cloud_outlined), title: Text(fleet.panelName), subtitle: Text(fleet.site)),
              if (fleet.account case final account?) ListTile(contentPadding: EdgeInsets.zero, leading: const Icon(Icons.person_outline), title: Text('${account['name']}'), subtitle: Text(_account(account))),
              ListTile(contentPadding: EdgeInsets.zero, leading: const Icon(Icons.link), title: const Text('更换订阅链接'), trailing: const Icon(Icons.chevron_right), onTap: () => _open(SubscribePage(fleet: fleet, change: true))),
              ListTile(contentPadding: EdgeInsets.zero, leading: const Icon(Icons.delete_outline), title: const Text('删除订阅'), onTap: _remove),
            ]),
            _group('运行', [
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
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
                ListTile(contentPadding: EdgeInsets.zero, leading: const Icon(Icons.battery_saver_outlined), title: const Text('允许后台运行'), subtitle: const Text('否则锁屏后，系统可能会断开隧道'), trailing: const Icon(Icons.chevron_right), onTap: () => attempt(context, widget.background.askUnrestricted)),
            ]),
            _group('关于', [
              ListTile(
                contentPadding: EdgeInsets.zero,
                leading: const Icon(Icons.info_outline),
                title: Text('$appName ${fleet.version}'),
                subtitle: const Text('开源软件，BSD 3-Clause 许可证'),
                onTap: () => launchUrl(Uri.parse('https://github.com/Dsd1001/mpx-fleet'), mode: LaunchMode.externalApplication),
              ),
              ListTile(contentPadding: EdgeInsets.zero, leading: const Icon(Icons.description_outlined), title: const Text('开源许可'), onTap: () => showLicensePage(context: context, applicationName: appName, applicationVersion: fleet.version)),
            ]),
          ]);
        },
      );

  Future<void> _remove() async {
    if (!await sure(context, '删除订阅？', '这台设备上的隧道会断开。以后可以用订阅链接重新添加。', '删除') || !mounted) return;
    await fleet.run('unsubscribe');
  }
}
