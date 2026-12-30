import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show ImageByteFormat;

import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:mpx_fleet/core.dart';
import 'package:mpx_fleet/system.dart';
import 'package:mpx_fleet/ui.dart';

/// Answers like the core, for one account.
class FakeCore implements Transport {
  final out = StreamController<String>();
  final commands = <Map<String, dynamic>>[];
  Map<String, dynamic> state = {
    'version': '1.0.0', 'subscribed': false, 'name': '', 'site': '', 'connect': false, 'tunnels': <dynamic>[],
  };

  void change(Map<String, dynamic> more) => out.add(jsonEncode({'state': state = {...state, ...more}}));

  static Map<String, dynamic> tunnel(String state, {int port = 21001, String message = '', bool off = false}) => {
        'id': '1', 'name': '香港', 'state': state, 'message': message, 'paths': state == 'connected' ? 2 : 0, 'relays': 3, 'rtt_ms': 38.4,
        'lines': [if (state == 'connected') for (final ms in [38.4, 41.2, 0]) {'connected': ms > 0, 'rtt_ms': ms, 'sent': 1 << 20, 'received': 244667733, 'reconnects': ms > 0 ? 0 : 2}],
        'details': {'scheduler': 'auto', 'connections': 2, 'retransmits': 1, 'pending_bytes': 0, 'reorder_bytes': 0, 'reorder_peak': 40960},
        'entries': [
          {'route': 'l1', 'name': '办公室', 'port': port, 'panel_port': 21001, 'connections': 2, 'sent': 1 << 20, 'received': 734003200, 'off': off},
          {'route': 'l2', 'name': '家里的服务器', 'port': 21002, 'panel_port': 21002, 'connections': 0, 'sent': 0, 'received': 0},
        ],
      };

  @override
  Stream<String> get lines => out.stream;
  @override
  Future<void> close() async {}
  @override
  void send(String line) {
    final c = jsonDecode(line) as Map<String, dynamic>;
    commands.add(c);
    void ok([Object? data]) => out.add(jsonEncode({'id': c['id'], 'ok': true, 'data': ?data}));
    switch (c['do']) {
      case 'subscribe' when !(c['link'] as String).endsWith('/abc'):
        out.add(jsonEncode({'id': c['id'], 'ok': false, 'error': {'code': 'invalid', 'message': '订阅链接无效或已重置，请重新复制'}}));
      case 'subscribe':
        change({
          'subscribed': true, 'name': '示例面板', 'site': 'panel.example.com',
          'account': {'name': 'alice', 'status': 'active', 'expires_at': 1830000000, 'traffic': {'used': 32212254720, 'limit': 107374182400}, 'device_limit': 3},
          'tunnels': [tunnel('off')],
        });
        ok();
      case 'connect':
        change({'connect': true, 'tunnels': [tunnel('connected')]});
        ok();
      case 'disconnect':
        change({'connect': false, 'tunnels': [tunnel('off')]});
        ok();
      case 'landing':
        change({'tunnels': [tunnel('connected', off: c['on'] == false)]});
        ok();
      case 'port':
        change({'tunnels': [tunnel('connected', port: c['port'] as int)]});
        ok();
      default:
        ok();
    }
  }
}

class FakeBackground extends Background {
  bool on = false;
  @override
  Future<bool> autostart() async => on;
  @override
  Future<void> setAutostart(bool value) async => on = value;
  @override
  Future<bool?> unrestricted() async => false;
}

/// With SHOTS=<folder> the pages are saved as pictures, to look at them.
final shots = Platform.environment['SHOTS'];
Future<void> shot(WidgetTester t, String name, [Size size = const Size(400, 760)]) async {
  if (shots == null) return;
  final layer = t.binding.renderViews.first.debugLayer! as OffsetLayer;
  await t.runAsync(() async {
    final image = await layer.toImage(Offset.zero & size * 2);
    final data = await image.toByteData(format: ImageByteFormat.png);
    await File('$shots/$name.png').writeAsBytes(data!.buffer.asUint8List());
  });
}

void main() {
  setUpAll(() async {
    if (shots == null) return;
    Future<ByteData> file(String p) async => ByteData.sublistView(await File(p).readAsBytes());
    await (FontLoader('PingFang SC')..addFont(file('/System/Library/Fonts/Supplemental/Arial Unicode.ttf'))).load();
    await (FontLoader('Roboto')..addFont(file('/System/Library/Fonts/Supplemental/Arial Unicode.ttf'))).load();
    await (FontLoader('MaterialIcons')..addFont(rootBundle.load('fonts/MaterialIcons-Regular.otf'))).load();
  });

  testWidgets('from the first link to removing it', (t) async {
    t.view
      ..physicalSize = const Size(800, 1520)
      ..devicePixelRatio = 2;
    addTearDown(t.view.reset);
    final copied = <String>[];
    var clip = 'https://panel.example.com/s/old\n';
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (c) async {
      if (c.method == 'Clipboard.setData') copied.add((c.arguments as Map)['text'] as String);
      if (c.method == 'Clipboard.getData') return {'text': clip};
      return null;
    });
    final core = FakeCore(), fleet = Fleet(core), background = FakeBackground();
    await t.pumpWidget(FleetApp(fleet: fleet, background: background));
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    core.change({});
    await t.pumpAndSettle();
    await t.tap(find.byTooltip('粘贴'));
    await t.pumpAndSettle();
    await shot(t, 'subscribe');
    await t.tap(find.text('添加并连接'));
    await t.pumpAndSettle();
    expect(find.text('订阅链接无效或已重置，请重新复制'), findsOneWidget);
    clip = 'https://panel.example.com/s/abc\n';
    await t.tap(find.byTooltip('粘贴'));
    await t.tap(find.text('添加并连接'));
    await t.pumpAndSettle();
    expect(core.commands[1], containsPair('link', 'https://panel.example.com/s/abc'));
    expect(find.text('已连接'), findsOneWidget);
    expect(find.text('2/3 在线'), findsOneWidget);
    expect(find.text('线路 3'), findsOneWidget);
    expect(find.text('38 ms'), findsOneWidget);
    expect(find.text('离线'), findsOneWidget);
    await shot(t, 'home');

    await t.tap(find.byTooltip('复制地址').first);
    await t.pumpAndSettle();
    expect(copied, ['127.0.0.1:21001']);
    await t.tap(find.byType(Switch).first);
    await t.pumpAndSettle();
    expect(core.commands.last, allOf(containsPair('do', 'landing'), containsPair('route', 'l1'), containsPair('on', false)));
    expect(t.widget<Switch>(find.byType(Switch).first).value, isFalse);
    await t.tap(find.byTooltip('修改端口').first);
    await t.pumpAndSettle();
    await t.enterText(find.byType(TextField), '1080');
    await t.tap(find.text('保存'));
    await t.pumpAndSettle();
    expect(core.commands.last, containsPair('port', 1080));
    expect(find.textContaining('127.0.0.1:1080'), findsOneWidget);

    await t.tap(find.text('线路'));
    await t.pumpAndSettle();
    await t.tap(find.text('详细数据'));
    await t.pumpAndSettle();
    expect(find.text('离线'), findsOneWidget);
    expect(find.text('调度方式'), findsOneWidget);
    await shot(t, 'lines');
    t.view.physicalSize = const Size(1720, 1200);
    await t.pumpAndSettle();
    await shot(t, 'wide-lines', const Size(860, 600));
    await t.tap(find.text('首页'));
    await t.pumpAndSettle();
    expect(find.text('本地端口'), findsOneWidget);
    await shot(t, 'wide-home', const Size(860, 600));
    await t.tap(find.text('设置'));
    await t.pumpAndSettle();
    await shot(t, 'wide-settings', const Size(860, 600));
    t.view.physicalSize = const Size(800, 1520);
    await t.pumpAndSettle();
    await t.tap(find.text('首页'));
    await t.pumpAndSettle();

    core.change({'connect': true, 'problem': '连不上面板：超时', 'tunnels': [FakeCore.tunnel('reconnecting', message: '同时在线的设备太多')], 'update': {'version': '1.1.0', 'url': 'https://example.com'}});
    await t.pumpAndSettle();
    expect(find.text('正在重新连接'), findsOneWidget);
    expect(find.textContaining('有新版本 1.1.0'), findsOneWidget);
    await shot(t, 'trouble');
    core.change({'problem': '', 'update': null, 'notice': '流量已用完', 'tunnels': <dynamic>[]});
    await t.pumpAndSettle();
    expect(find.text('流量已用完'), findsOneWidget);

    await t.tap(find.text('设置'));
    await t.pumpAndSettle();
    await t.tap(find.text('开机自动启动'));
    await t.pumpAndSettle();
    expect(background.on, isTrue);
    await shot(t, 'settings');
    expect(find.text('panel.example.com'), findsOneWidget);
    await t.tap(find.text('更换订阅链接'));
    await t.pumpAndSettle();
    await t.enterText(find.byType(TextField), 'https://panel.example.com/s/new/abc');
    await t.tap(find.widgetWithText(FilledButton, '更换'));
    await t.pumpAndSettle();
    expect(core.commands.last, containsPair('link', 'https://panel.example.com/s/new/abc'));
    await t.tap(find.text('删除订阅'));
    await t.pumpAndSettle();
    await t.tap(find.widgetWithText(FilledButton, '删除'));
    await t.pumpAndSettle();
    expect(core.commands.last['do'], 'unsubscribe');
    core.change({'subscribed': false, 'problem': '订阅链接已失效，请换成新的链接', 'tunnels': <dynamic>[]});
    await t.pumpAndSettle();
    expect(find.text('订阅链接已失效，请换成新的链接'), findsOneWidget);
    await t.pump(const Duration(seconds: 5));
  });
}
