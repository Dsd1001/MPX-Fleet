import 'dart:io';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';

import 'core.dart';
import 'system.dart';
import 'ui.dart';

const version = String.fromEnvironment('MPX_VERSION', defaultValue: '2.0.0');

Future<void> main(List<String> args) async {
  WidgetsFlutterBinding.ensureInitialized();
  if (Platform.isAndroid) {
    await SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);
    runApp(FleetApp(fleet: Fleet(AndroidTransport()), background: AndroidBackground()));
    return;
  }
  Desktop? desktop;
  final quit = args.contains('--quit');
  if (!await firstInstance(quit, (q) => q ? desktop?.quit() : desktop?.show()) || quit) exit(0);
  final here = File(Platform.resolvedExecutable).parent.path;
  final core = Platform.isWindows ? '$here\\core\\mpx-fleet.exe' : '$here/../Resources/mpx-fleet';
  final home = await getApplicationSupportDirectory();
  final fleet = Fleet(ProcessTransport(Platform.environment['MPX_FLEET_CORE'] ?? core, ['agent', '--state', Platform.environment['MPX_FLEET_STATE'] ?? home.path, '--app-version', version]));
  await (desktop = Desktop(fleet)).start(hidden: args.contains('--hidden'));
  runApp(FleetApp(fleet: fleet, background: Platform.isWindows ? WindowsBackground() : MacBackground()));
}
