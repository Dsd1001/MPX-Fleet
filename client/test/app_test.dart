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
    'version': '1.0.0', 'signed_in': '', 'panel': '', 'info': <String, dynamic>{}, 'connect': false, 'tunnels': <dynamic>[],
  };

  void change(Map<String, dynamic> more) => out.add(jsonEncode({'state': state = {...state, ...more}}));

  static Map<String, dynamic> tunnel(String state, {int port = 21001, String message = ''}) => {
        'id': '1', 'name': '香港', 'state': state, 'message': message, 'paths': state == 'connected' ? 3 : 0, 'relays': 3, 'rtt_ms': 38.4,
        'entries': [
          {'route': 'l1', 'name': '办公室', 'port': port, 'panel_port': 21001, 'connections': 2, 'sent': 1 << 20, 'received': 734003200},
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
      case 'login' when c['password'] != 'right':
        out.add(jsonEncode({'id': c['id'], 'ok': false, 'error': {'code': 'login_failed', 'message': '账号或密码不对'}}));
      case 'login':
        change({
          'signed_in': 'account', 'panel': 'https://panel.example.com',
          'info': {'name': '示例面板', 'features': ['login', 'link', 'devices', 'password']},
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
      case 'port':
        change({'tunnels': [tunnel('connected', port: c['port'] as int)]});
        ok();
      case 'devices':
        ok({'limit': 3, 'devices': [
          {'id': 'a', 'name': '我的电脑', 'platform': 'macos', 'version': '1.0.0', 'last_seen': 1790000000, 'current': true},
          {'id': 'b', 'name': 'Pixel', 'platform': 'android', 'version': '1.0.0', 'last_seen': 1790000000, 'current': false},
        ]});
      case 'my_link':
        ok({'url': 'https://panel.example.com/api/v1/mpx/link/0123456789abcdef'});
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
Future<void> shot(WidgetTester t, String name) async {
  if (shots == null) return;
  final layer = t.binding.renderViews.first.debugLayer! as OffsetLayer;
  await t.runAsync(() async {
    final image = await layer.toImage(Offset.zero & const Size(400, 760) * 2);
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

  testWidgets('from signing in to signing out', (t) async {
    t.view
      ..physicalSize = const Size(800, 1520)
      ..devicePixelRatio = 2;
    addTearDown(t.view.reset);
    final copied = <String>[];
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (c) async {
      if (c.method == 'Clipboard.setData') copied.add((c.arguments as Map)['text'] as String);
      return null;
    });
    final core = FakeCore(), fleet = Fleet(core), background = FakeBackground();
    await t.pumpWidget(FleetApp(fleet: fleet, background: background));
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    core.change({});
    await t.pumpAndSettle();
    Finder field(String label) => find.byKey(ValueKey(label));
    await t.enterText(field('面板地址'), 'https://panel.example.com');
    await t.enterText(field('账号'), ' alice ');
    await t.enterText(field('密码'), 'wrong');
    await t.tap(find.text('登录并连接'));
    await t.pumpAndSettle();
    expect(find.text('账号或密码不对'), findsOneWidget);
    await shot(t, 'login');
    await t.enterText(field('密码'), 'right');
    await t.tap(find.text('登录并连接'));
    await t.pumpAndSettle();
    expect(core.commands[1], containsPair('account', 'alice'));
    expect(find.text('已连接'), findsOneWidget);
    expect(find.text('3/3 条线路 · 38 ms'), findsOneWidget);
    await shot(t, 'home');

    await t.tap(find.byTooltip('复制地址').first);
    await t.pumpAndSettle();
    expect(copied, ['127.0.0.1:21001']);
    await t.tap(find.text('办公室'));
    await t.pumpAndSettle();
    await t.enterText(find.byType(TextField), '1080');
    await t.tap(find.text('保存'));
    await t.pumpAndSettle();
    expect(core.commands.last, containsPair('port', 1080));
    expect(find.textContaining('127.0.0.1:1080'), findsOneWidget);

    core.change({'connect': true, 'problem': '连不上面板：超时', 'tunnels': [FakeCore.tunnel('reconnecting', message: '同时在线的设备太多')], 'update': {'version': '1.1.0', 'url': 'https://example.com'}});
    await t.pumpAndSettle();
    expect(find.text('正在重新连接'), findsOneWidget);
    expect(find.textContaining('有新版本 1.1.0'), findsOneWidget);
    await shot(t, 'trouble');
    core.change({'problem': '', 'update': null, 'notice': '流量已用完', 'tunnels': <dynamic>[]});
    await t.pumpAndSettle();
    expect(find.text('流量已用完'), findsOneWidget);

    await t.tap(find.byTooltip('设置'));
    await t.pumpAndSettle();
    await t.tap(find.text('开机自动启动'));
    await t.pumpAndSettle();
    expect(background.on, isTrue);
    await shot(t, 'settings');
    await t.tap(find.text('已登录的设备'));
    await t.pumpAndSettle();
    expect(find.text('2 / 3 台'), findsOneWidget);
    await shot(t, 'devices');
    await t.tap(find.byTooltip('移除'));
    await t.pumpAndSettle();
    await t.tap(find.widgetWithText(FilledButton, '移除'));
    await t.pumpAndSettle();
    expect(core.commands.map((c) => c['do']), contains('remove_device'));
    await t.pageBack();
    await t.pumpAndSettle();
    await t.tap(find.text('个人链接'));
    await t.pumpAndSettle();
    await t.tap(find.text('复制'));
    await t.pumpAndSettle();
    expect(copied.last, endsWith('/link/0123456789abcdef'));
    await t.tapAt(const Offset(5, 5));
    await t.pumpAndSettle();
    await t.tap(find.text('退出登录'));
    await t.pumpAndSettle();
    await t.tap(find.widgetWithText(FilledButton, '退出'));
    await t.pumpAndSettle();
    expect(core.commands.last['do'], 'logout');
    core.change({'signed_in': '', 'problem': '登录已失效，请重新登录', 'tunnels': <dynamic>[]});
    await t.pumpAndSettle();
    expect(find.text('登录已失效，请重新登录'), findsOneWidget);
    await t.pump(const Duration(seconds: 5));
  });
}
