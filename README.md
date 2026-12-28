# utils

Kleine, eigenständige Kommandozeilenprogramme. Jedes liegt in einem eigenen Ordner mit eigenem `Dockerfile` und wird einzeln veröffentlicht.

| Werkzeug | Zweck |
|---|---|
| [pdfmerge](pdfmerge/README.md) | Fügt viele ähnliche PDFs verlustfrei zu einer kleinen Datei zusammen |

## Verwenden

Fertige Programme samt Prüfsummen liegen unter [Releases](https://github.com/ofelos/utils/releases), gebaut für `linux/amd64` ab Debian 12 (glibc 2.36).

In einem Dockerfile, mit der Prüfsumme aus dem Release:

```dockerfile
ADD --checksum=sha256:<prüfsumme> --chmod=755 \
    https://github.com/ofelos/utils/releases/download/pdfmerge-v<version>/pdfmerge-linux-amd64 \
    /usr/local/bin/pdfmerge
```

Selbst bauen geht mit Docker, das Programm liegt danach in `dist`:

```bash
docker build --platform linux/amd64 --output dist pdfmerge
```

## Veröffentlichen

1. Version im Werkzeug erhöhen. Bei `pdfmerge` steht sie in `Cargo.toml`, ein `cargo build` zieht `Cargo.lock` nach.
2. Nach `main` mergen.
3. Tag aus Ordnername und Version setzen:

```bash
git tag pdfmerge-v1.2.3 && git push origin pdfmerge-v1.2.3
```

Der Workflow baut und testet das Programm, vergleicht seine Version mit dem Tag und legt das Release an.

## Neues Werkzeug

Ordner mit `Dockerfile` anlegen, dessen letzte Stufe nur `/<ordnername>` und die Lizenztexte enthält. Das Programm muss auf `--version` mit `<ordnername> <version>` antworten. Danach den Ordner in `.github/workflows/ci.yml` und `.github/dependabot.yml` eintragen.
