import 'dart:async';
import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:tray_manager/legacy.dart';
import 'package:window_manager/legacy.dart';

import 'core.dart';

const appName = 'MPX Fleet';

/// Being there without the user opening the app.
abstract class Background {
  Future<bool> autostart();
  Future<void> setAutostart(bool on);

  /// Whether the system leaves the app alone in the background; null where
  /// that needs no permission.
  Future<bool?> unrestricted() async => null;
  Future<void> askUnrestricted() async {}
}

class WindowsBackground extends Background {
  static const _key = r'HKCU\Software\Microsoft\Windows\CurrentVersion\Run';
  Future<int> _reg(List<String> a) async => (await Process.run('${Platform.environment['SystemRoot'] ?? r'C:\Windows'}\\System32\\reg.exe', a)).exitCode;
  @override
  Future<bool> autostart() async => await _reg(['query', _key, '/v', appName]) == 0;
  @override
  Future<void> setAutostart(bool on) async {
    await _reg(on ? ['add', _key, '/v', appName, '/t', 'REG_SZ', '/d', '"${Platform.resolvedExecutable}" --hidden', '/f'] : ['delete', _key, '/v', appName, '/f']);
    if (await autostart() != on) throw const CoreError('设置没有成功，请检查安全软件是否拦截');
  }
}

class MacBackground extends Background {
  File get _agent => File('${Platform.environment['HOME']}/Library/LaunchAgents/io.github.dsd1001.mpxfleet.plist');
  @override
  Future<bool> autostart() async => _agent.existsSync();
  @override
  Future<void> setAutostart(bool on) async {
    if (!on) {
      if (_agent.existsSync()) _agent.deleteSync();
      return;
    }
    final program = Platform.resolvedExecutable.replaceAll('&', '&amp;').replaceAll('<', '&lt;');
    if (program.contains('/AppTranslocation/') || program.startsWith('/Volumes/')) throw const CoreError('请先把 MPX Fleet 拖到「应用程序」文件夹，再打开一次');
    _agent.parent.createSync(recursive: true);
    _agent.writeAsStringSync('''
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>io.github.dsd1001.mpxfleet</string>
<key>ProgramArguments</key><array><string>$program</string><string>--hidden</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>
''');
  }
}

class AndroidBackground extends Background {
  @override
  Future<bool> autostart() async => await AndroidTransport.app.invokeMethod<bool>('autostart') ?? false;
  @override
  Future<void> setAutostart(bool on) => AndroidTransport.app.invokeMethod<void>('setAutostart', on);
  @override
  Future<bool?> unrestricted() => AndroidTransport.app.invokeMethod<bool>('unrestricted');
  @override
  Future<void> askUnrestricted() => AndroidTransport.app.invokeMethod<void>('askUnrestricted');
}

const _instancePort = 47831;

/// A second start only passes on what it wants: show the window, or quit.
Future<bool> firstInstance(bool quit, void Function(bool quit) asked) async {
  try {
    final s = await ServerSocket.bind(InternetAddress.loopbackIPv4, _instancePort);
    s.listen((c) => c.listen((data) => asked(String.fromCharCodes(data) == 'quit'), onError: (_) {}));
    return true;
  } on SocketException {
    try {
      final s = await Socket.connect(InternetAddress.loopbackIPv4, _instancePort, timeout: const Duration(seconds: 2));
      s.write(quit ? 'quit' : 'show');
      await s.flush();
      // Closed by the other side when it has ended.
      if (quit) await s.drain<void>().timeout(const Duration(seconds: 15), onTimeout: () {}).catchError((_) {});
      s.destroy();
    } on SocketException {
      return true; // the port is blocked, not taken by us
    }
    return false;
  }
}

/// Closing the window keeps the tunnels; the tray icon ends the app.
class Desktop with WindowListener, TrayListener {
  Desktop(this.fleet);
  final Fleet fleet;
  String _shown = '';

  Future<void> start({required bool hidden}) async {
    await windowManager.ensureInitialized();
    unawaited(windowManager.waitUntilReadyToShow(const WindowOptions(size: Size(420, 700), minimumSize: Size(360, 560), center: true, title: appName), () async {
      if (!hidden) await windowManager.show();
    }));
    await windowManager.setPreventClose(true);
    windowManager.addListener(this);
    trayManager.addListener(this);
    await trayManager.setIcon(Platform.isWindows ? 'assets/tray.ico' : 'assets/tray.png', isTemplate: Platform.isMacOS);
    fleet.addListener(_refresh);
    await _menu();
  }

  void _refresh() {
    final now = '${fleet.summary}${fleet.on}${fleet.signedIn}';
    if (now == _shown) return;
    _shown = now;
    unawaited(trayManager.setToolTip('$appName\n${fleet.summary}'));
    unawaited(_menu());
  }

  Future<void> _menu() => trayManager.setContextMenu(Menu(items: [
        MenuItem(label: fleet.summary, disabled: true),
        MenuItem.separator(),
        MenuItem(label: '打开', onClick: (_) => show()),
        if (fleet.signedIn.isNotEmpty) MenuItem(label: fleet.on ? '断开' : '连接', onClick: (_) => unawaited(fleet.run(fleet.on ? 'disconnect' : 'connect').catchError((_) {}))),
        MenuItem.separator(),
        MenuItem(label: '退出', onClick: (_) => unawaited(quit())),
      ]));

  void show() {
    unawaited(windowManager.show());
    unawaited(windowManager.focus());
  }

  Future<void> quit() async {
    await fleet.close();
    await trayManager.destroy();
    await windowManager.setPreventClose(false);
    await windowManager.destroy();
    exit(0);
  }

  @override
  void onWindowClose() => unawaited(windowManager.hide());
  @override
  void onTrayIconMouseDown() => Platform.isMacOS ? unawaited(trayManager.popUpContextMenu()) : show();
  @override
  void onTrayIconRightMouseDown() => unawaited(trayManager.popUpContextMenu());
}
