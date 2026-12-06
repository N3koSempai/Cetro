#!/usr/bin/env bash
# Extracts the strings of the source into po/cetro-browser.pot and merges them into every .po.
# Run inside the GNOME SDK: tools/in-sdk.sh tools/update-po.sh
set -euo pipefail
cd "$(dirname "$0")/.."
find src -name '*.rs' | LC_ALL=C sort | xgettext --files-from=- \
  --language=Rust --from-code=UTF-8 --add-comments=TRANSLATORS \
  --keyword --keyword=tr --keyword=trf:1 --keyword=trn:1,2 --keyword=n_ \
  --package-name=cetro-browser --msgid-bugs-address=https://github.com/N3koSempai/Cetro/issues \
  -o po/cetro-browser.pot
for lang in $(grep -v '^#' po/LINGUAS); do
  msgmerge --quiet --update --backup=none "po/$lang.po" po/cetro-browser.pot
  msgfmt --check --statistics -o /dev/null "po/$lang.po"
done
