#!/bin/sh
# Gibt die Lizenztexte aller Pakete aus, die im Programm stecken, dazu die der
# Rust-Standardbibliothek. Sie müssen mit dem Programm ausgeliefert werden.
set -eu

vendor="$(mktemp -d)"
cargo vendor --locked "$vendor" > /dev/null

for crate in $(cargo tree --locked -e normal --prefix none --format '{p}' | cut -d ' ' -f 1 | sort -u); do
    [ "$crate" != pdfmerge ] || continue
    files="$(find "$vendor/$crate" -type f \( -iname 'LICENSE*' -o -iname 'COPYING*' -o -iname 'NOTICE*' \) | sort)"
    [ -n "$files" ] || { echo "Kein Lizenztext in $crate" >&2; exit 1; }
    for file in $files; do
        printf '\n===== %s =====\n\n' "${file#"$vendor"/}"
        cat "$file"
    done
done

printf '\n===== Rust-Standardbibliothek =====\n\n'
sed -e 's/<[^>]*>//g' -e 's/&#34;/"/g' -e "s/&#39;/'/g" -e 's/&lt;/</g' -e 's/&gt;/>/g' -e 's/&amp;/\&/g' -e 's/[[:space:]]*$//' \
    "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" | cat -s
rm -r "$vendor"
