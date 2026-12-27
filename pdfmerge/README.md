# pdfmerge

Fügt viele ähnliche PDFs verlustfrei zu einer möglichst kleinen Datei zusammen. Gedacht für Serien wie Briefe, Urkunden oder Rechnungen, die sich Layout, Bilder und Schriften teilen und nur in wenigen Angaben unterscheiden.

```bash
pdfmerge --pdf14 -o ziel.pdf brief1.pdf brief2.pdf ...
```

`pdfmerge --help` nennt alle Optionen und Exitcodes. Die Reihenfolge der Dateien bleibt erhalten.

### Ohne Zwischendateien

Mit `-` kommen die Dateien über die Standardeingabe: je Datei eine Zeile mit der Länge in Bytes, dann der Inhalt, zum Schluss eine Zeile `0`. Fehlt die Schlusszeile, gilt die Übertragung als abgerissen und es entsteht keine Zieldatei. Dasselbe gilt, wenn nach ihr noch etwas kommt, denn eine leere Datei sähe sonst wie das Ende aus. Wer abbrechen will, schließt die Eingabe also einfach ohne `0`.

```bash
for f in a.pdf b.pdf; do wc -c < "$f" | tr -d ' '; cat "$f"; done | { cat; echo 0; } | pdfmerge --pdf14 -o ziel.pdf -
```

## Arbeitsweise

- Jeder Inhalt (Bild, Schrift, Formular, Seiteninhalt) steht genau einmal im Ergebnis, erkannt am Blake3-Wert, auch über Dateigrenzen und verschiedene Kodierungen hinweg.
- Seiten werden nicht neu gerendert. Text, Vektoren, CMYK- und Sonderfarben, Bildauflösung und JPEG-Daten bleiben unverändert.
- Unkomprimierte und Flate-komprimierte Daten werden dichter gepackt und vor dem Schreiben gegengeprüft.
- Die Zieldatei entsteht erst, wenn alles gelungen ist. Bei Fehlern bleibt eine vorhandene Datei unberührt.

## Grenzen

- Verschlüsselte und beschädigte Dateien, Dateien ohne Seiten oder über 512 MiB und Dateien mit ausgeblendeten Ebenen werden abgewiesen.
- Lesezeichen, Metadaten, Barrierefreiheits-Struktur und benannte Sprungziele entfallen.
- Fehlende Schriften werden nicht nachträglich eingebettet.

## Entwickeln

Braucht Blood 0.0.25.

```bash
blood test && blood lint && blood build
```
