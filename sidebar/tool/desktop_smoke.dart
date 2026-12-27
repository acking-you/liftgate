// Run explicitly with flutter test tool/desktop_smoke.dart after building
// the native library. Only synthetic content in a temporary folder is used.
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:liftgate_sidebar/platform/gateway_ffi.dart';

void main() {
  test(
    'drafts work offline and saving never overwrites an existing file',
    () async {
      final root = await Directory.systemTemp.createTemp('liftgate-182-');
      try {
        final src = File('${root.path}/收件.txt');
        await src.writeAsString('original');
        final state = await desktopRequest({
          'add': [src.path, src.path],
        });
        expect(state['failure'], 'overlap');
        expect(state['link'], isNull);
        expect(state['owner'], isFalse);
        final item = (state['draft'] as List).single;
        expect(item['name'], '收件.txt');
        expect(item.containsKey('path'), false);
        final preview = await desktopRequest({
          'preview': {'id': item['id'], 'text': true},
        });
        expect(preview['data'], 'original');
        Future<dynamic> write(String path) => desktopRequest({
          'save': {'path': path, 'text': 'translation'},
        });
        expect((await write(src.path))['failure'], 'write');
        expect(src.readAsStringSync(), 'original');
        final destination = File('${root.path}/译文.txt');
        expect((await write(destination.path))['ok'], true);
        expect(destination.readAsStringSync(), 'translation');
        expect((await desktopRequest('clear'))['draft'], isEmpty);
      } finally {
        await root.delete(recursive: true);
      }
    },
  );
}
