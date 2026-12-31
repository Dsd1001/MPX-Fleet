import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// Where the core runs. It is `mpx-fleet agent`: one JSON document a line in
/// both directions.
abstract class Transport {
  Stream<String> get lines;
  void send(String line);
  Future<void> close() async {}
}

/// Computers: a child process, which ends when its input does.
class ProcessTransport implements Transport {
  ProcessTransport(this.executable, this.arguments);
  final String executable;
  final List<String> arguments;
  final _lines = StreamController<String>();
  Process? _process;
  bool _closed = false;

  @override
  Stream<String> get lines {
    unawaited(_run());
    return _lines.stream;
  }

  Future<void> _run() async {
    for (var wait = 1; !_closed; wait = (wait * 2).clamp(1, 30)) {
      final began = DateTime.now();
      try {
        final p = await Process.start(executable, arguments);
        _process = p;
        unawaited(p.stdin.done.catchError((_) {}));
        p.stderr.transform(utf8.decoder).listen((_) {}, onError: (_) {});
        await p.stdout.transform(utf8.decoder).transform(const LineSplitter()).forEach(_lines.add);
        await p.exitCode;
      } catch (e) {
        _note('内核没有启动，请检查安全软件是否拦截了它：$e');
      }
      _process = null;
      if (_closed) return;
      if (DateTime.now().difference(began).inMinutes > 1) wait = 1;
      _note('内核已停止，$wait 秒后重新启动');
      await Future<void>.delayed(Duration(seconds: wait));
    }
  }

  void _note(String text) => _lines.add(jsonEncode({'log': {'at': DateTime.now().millisecondsSinceEpoch ~/ 1000, 'text': text}}));

  @override
  void send(String line) {
    final p = _process;
    if (p == null) throw const CoreError('内核还没有启动，请稍后再试');
    p.stdin.writeln(line);
  }

  @override
  Future<void> close() async {
    _closed = true;
    final p = _process;
    if (p == null) return;
    await p.stdin.close().catchError((_) {});
    await p.exitCode.timeout(const Duration(seconds: 5), onTimeout: () {
      p.kill();
      return 0;
    });
  }
}

/// Android: the process belongs to the app's service, so that it goes on
/// without this screen.
class AndroidTransport implements Transport {
  static const _events = EventChannel('mpx/core');
  static const app = MethodChannel('mpx/app');

  @override
  Stream<String> get lines => _events.receiveBroadcastStream().map((l) => l as String);
  @override
  void send(String line) => unawaited(app.invokeMethod<void>('send', line));
  @override
  Future<void> close() async {}
}

class CoreError implements Exception {
  const CoreError(this.message, [this.code = '']);
  final String message, code;
  @override
  String toString() => message;
}

class Landing {
  Landing(this.tunnel, Map<String, dynamic> j)
      : route = j['route'] as String,
        name = j['name'] as String,
        port = j['port'] as int,
        panelPort = j['panel_port'] as int,
        connections = j['connections'] as int,
        sent = j['sent'] as int,
        received = j['received'] as int,
        off = j['off'] == true,
        problem = j['problem'] as String? ?? '';
  final Tunnel tunnel;
  final bool off;
  final String route, name, problem;
  final int port, panelPort, connections, sent, received;
  String get address => '127.0.0.1:$port';
}

/// The connection over one relay.
class Line {
  Line(Map<String, dynamic> j)
      : connected = j['connected'] as bool,
        connecting = j['connecting'] == true,
        rtt = (j['rtt_ms'] as num).toDouble(),
        sent = j['sent'] as int,
        received = j['received'] as int,
        reconnects = j['reconnects'] as int;
  final bool connected, connecting;
  final double rtt;
  final int sent, received, reconnects;
  int up = 0, down = 0; // a second
  String get delay => connected ? '${rtt.round()} ms' : connecting ? '连接中' : '离线';
}

class Tunnel {
  Tunnel(Map<String, dynamic> j)
      : id = j['id'] as String,
        name = j['name'] as String,
        state = j['state'] as String,
        message = j['message'] as String? ?? '',
        paths = j['paths'] as int,
        relays = j['relays'] as int,
        lines = [for (final l in j['lines'] as List) Line(l as Map<String, dynamic>)],
        details = j['details'] as Map<String, dynamic>? ?? const {} {
    landings = [for (final e in j['entries'] as List) Landing(this, e as Map<String, dynamic>)];
  }
  final String id, name, state, message;
  final int paths, relays;
  final List<Line> lines;
  final Map<String, dynamic> details;
  late final List<Landing> landings;
}

/// What the core last said about this device.
class Fleet extends ChangeNotifier {
  Fleet(this._transport) {
    _transport.lines.listen(_take, onError: (_) {});
  }
  final Transport _transport;
  final _waiting = <int, Completer<dynamic>>{};
  int _next = 0;

  bool ready = false;
  Map<String, dynamic> _state = const {};
  List<Tunnel> tunnels = const [];
  final List<String> logs = [];
  int upSpeed = 0, downSpeed = 0;
  int _sent = 0, _received = 0;
  DateTime? _measured;

  bool get subscribed => _state['subscribed'] == true;
  String get version => _state['version'] as String? ?? '';
  String get panelName => _state['name'] as String? ?? '';
  String get site => _state['site'] as String? ?? '';
  Map<String, dynamic>? get account => _state['account'] as Map<String, dynamic>?;
  String get notice => _state['notice'] as String? ?? '';
  String get problem => _state['problem'] as String? ?? '';
  bool get on => _state['connect'] == true;
  Map<String, dynamic>? get update => _state['update'] as Map<String, dynamic>?;
  bool get connected => on && tunnels.isNotEmpty && tunnels.every((t) => t.state == 'connected');
  bool get anyConnected => on && tunnels.any((t) => t.state == 'connected');

  /// One line for the tray and the big button.
  String get summary {
    if (!subscribed) return '还没有订阅';
    if (notice.isNotEmpty) return notice;
    if (!on) return '未连接';
    if (connected) return '已连接';
    if (anyConnected) return '部分隧道已连接';
    return tunnels.any((t) => t.state == 'reconnecting') ? '正在重新连接' : tunnels.any((t) => t.state == 'error') ? '没有连上' : '正在连接';
  }

  void _take(String line) {
    final Object? j;
    try {
      j = jsonDecode(line);
    } on FormatException {
      return;
    }
    if (j is! Map<String, dynamic>) return;
    if (j['state'] case final Map<String, dynamic> s) {
      _state = s;
      final before = tunnels;
      tunnels = [for (final t in s['tunnels'] as List) Tunnel(t as Map<String, dynamic>)];
      _measure(before);
      ready = true;
      notifyListeners();
    } else if (j['log'] case final Map<String, dynamic> l) {
      final at = DateTime.fromMillisecondsSinceEpoch((l['at'] as int) * 1000);
      logs.add('${at.toString().substring(5, 19)}  ${l['text']}');
      if (logs.length > 500) logs.removeRange(0, 100);
      notifyListeners();
    } else if (_waiting.remove(j['id']) case final Completer<dynamic> c) {
      if (j['ok'] == true) {
        c.complete(j['data']);
      } else {
        final e = j['error'] as Map<String, dynamic>? ?? const {};
        c.completeError(CoreError('${e['message'] ?? '没有成功'}', '${e['code'] ?? ''}'));
      }
    }
  }

  void _measure(List<Tunnel> old) {
    var up = 0, down = 0;
    for (final l in tunnels.expand((t) => t.landings)) {
      up += l.sent;
      down += l.received;
    }
    final now = DateTime.now(), before = _measured;
    final ms = before == null ? 0 : now.difference(before).inMilliseconds;
    if (ms > 0 && ms < 400) {
      // An extra state after a command: the speeds stay.
      _eachLine(old, (was, l) {
        l.up = was.up;
        l.down = was.down;
      });
      return;
    }
    _eachLine(_lastMeasured, (was, l) {
      l.up = l.sent > was.sent ? (l.sent - was.sent) * 1000 ~/ ms.clamp(400, 1500) : 0;
      l.down = l.received > was.received ? (l.received - was.received) * 1000 ~/ ms.clamp(400, 1500) : 0;
    });
    _lastMeasured = tunnels;
    upSpeed = ms > 0 && up > _sent ? (up - _sent) * 1000 ~/ ms.clamp(400, 1500) : 0;
    downSpeed = ms > 0 && down > _received ? (down - _received) * 1000 ~/ ms.clamp(400, 1500) : 0;
    _sent = up;
    _received = down;
    _measured = now;
    // Without traffic there is no new state to say that it has stopped.
    _idle?.cancel();
    _idle = Timer(const Duration(milliseconds: 2500), () {
      if (upSpeed + downSpeed == 0) return;
      upSpeed = downSpeed = 0;
      for (final l in tunnels.expand((t) => t.lines)) {
        l.up = l.down = 0;
      }
      notifyListeners();
    });
  }

  Timer? _idle;
  List<Tunnel> _lastMeasured = const [];

  void _eachLine(List<Tunnel> old, void Function(Line was, Line now) what) {
    for (final t in tunnels) {
      for (final o in old) {
        if (o.id != t.id || o.lines.length != t.lines.length) continue;
        for (final (i, l) in t.lines.indexed) {
          what(o.lines[i], l);
        }
      }
    }
  }

  Future<dynamic> run(String command, [Map<String, Object?> more = const {}]) async {
    final id = ++_next, c = Completer<dynamic>();
    _waiting[id] = c;
    try {
      _transport.send(jsonEncode({'id': id, 'do': command, ...more}));
      return await c.future.timeout(const Duration(seconds: 75), onTimeout: () => throw const CoreError('没有回应，请再试一次'));
    } finally {
      _waiting.remove(id);
    }
  }

  Future<void> close() async {
    _idle?.cancel();
    await _transport.close();
  }
}

String size(num n) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  var i = 0;
  var v = n.toDouble();
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return '${v.toStringAsFixed(i == 0 || v >= 100 ? 0 : 1)} ${units[i]}';
}
