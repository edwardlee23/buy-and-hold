<p align="center">
  <img src="assets/icon-256.png" width="128" alt="App-Symbol von Buy and Hold">
</p>

# Buy and Hold

[English](README.md) | [繁體中文](README.zh-TW.md) | [日本語](README.ja.md) | Deutsch | [한국어](README.ko.md) <!-- cjk-ok: links to the READMEs in the other languages -->

[![CI](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Sortiere und filtere deine Steam-Bibliothek und versieh sie mit Notizen: eine Desktop-App für Windows mit Kommandozeilenprogramm, die auf Steam nur lesend zugreift.

![Die Bibliothek wird nach zwei Spalten sortiert, nach einem Tag gefiltert und auf Karten umgestellt, dann werden die Details eines Spiels geöffnet](docs/demo.de.gif)

*Die Aufnahme zeigt den Demomodus der App: echte Steam-Spiele mit ihren öffentlichen Shop-Daten und Titelbildern, nur zur Veranschaulichung. Sie gehören einem erfundenen Spieler; Account, Spielzeiten, Kollektionen und Notizen sind ausgedacht. Buy and Hold steht in keiner Verbindung zu Valve oder den Publishern der Spiele; Marken und Bilder gehören ihren jeweiligen Eigentümern.*

## Was die App kann

Buy and Hold liest deine Steam-Kollektionen und Spielzeiten aus dem Steam-Ordner auf deinem Computer, ergänzt Rezensionen, Erscheinungsdaten, Tags, Preise und weitere Spalten aus dem Steam-Shop und der Web-API und zeigt die ganze Bibliothek in einer Tabelle oder als Karten. Du kannst:

- nach mehreren Spalten gleichzeitig sortieren (Umschalt+Klick auf eine Spaltenüberschrift fügt eine Ebene hinzu) und nach Name, Tags, Spielstatus, Funktionen, Sprachen, Rezensionen, Spielzeit, Freunden, die ein Spiel auch besitzen, und mehr filtern;
- deine Kollektionen, auch die dynamischen, die gesamte Bibliothek und die Wunschliste mit ihren Preisen und Rabatten ansehen;
- für ein Spiel der Wunschliste einen Zielpreis festlegen: Die App markiert die Spiele, die ihn erreicht haben, zeigt auf Wunsch nur diese und sagt, wie viele seit dem letzten Start dazugekommen sind;
- die Details eines Spiels öffnen: alle Spalten, seine Errungenschaften und wie selten sie sind, die neuesten Ankündigungen des Entwicklers, seine DLCs (markiert sind die, von denen bekannt ist, dass du sie besitzt oder installiert hast), die Spielzeit der letzten 12 Monate und die erfassten Preise;
- wählen, welche Spalten die Tabelle zeigt und in welcher Reihenfolge;
- zu jedem Spiel eigene Notizen führen (Status, eigene Wertung, Text) und eigene Tags vergeben, die Bibliothek mit selbst gewählten Gewichtungen nach Punkten bewerten und Ansichten speichern;
- festhalten, wann du ein Spiel durchgespielt hast: Die App trägt den Tag ein, wenn du den Status auf „Durchgespielt“ setzt, und für Spiele von früher gibst du ihn selbst ein. Dafür gibt es eine Spalte, die anfangs ausgeblendet ist, und einen Filter, und die Statistik nennt die Spiele, die du in einem Zeitraum, etwa einem Kalenderjahr, durchgespielt hast;
- sehen, wie viele Errungenschaften du in einem Zeitraum freigeschaltet hast und in welchen Spielen, auch in Jahren, in denen du die App noch nicht hattest: Steam speichert die Tage. Gezählt werden nur Spiele, deren Errungenschaften die App kennt;
- die nächsten Spiele in einer Warteschlange in deiner eigenen Reihenfolge aufstellen: Füge ein Spiel über sein Menü oder seine Details hinzu und verschiebe es nach oben, nach unten oder an den Anfang. Ein Spiel, das du durchgespielt oder abgebrochen hast, verlässt die Warteschlange. Für sie gibt es eine Spalte, die anfangs ausgeblendet ist, und einen Filter;
- die letzten Änderungen an Notizen, Tags, Zielpreisen und der Warteschlange rückgängig machen, auch wenn sie viele Spiele auf einmal betrafen (bis die App geschlossen wird);
- verfolgen, wie sich deine Spielzeit entwickelt: Die App erfasst sie an jedem Tag, an dem sie läuft.

An Steam ändert die App nie etwas: Die Dateien von Steam werden nur gelesen, und deine Kollektionen bleiben, wie sie sind.

Die Oberfläche gibt es auf Englisch, traditionellem Chinesisch, Japanisch, Deutsch und Koreanisch. Die japanische, die deutsche und die koreanische Übersetzung wurden noch nicht von Muttersprachlern geprüft: Korrekturen sind willkommen, als Issue oder Pull Request. Auch die deutsche Übersetzung dieser README hat noch kein Muttersprachler geprüft; Korrekturen sind hier genauso willkommen.

Die App steht in keiner Verbindung zu Valve. Steam ist eine Marke der Valve Corporation.

## Installation

Du brauchst Windows 10 oder 11 in der 64-Bit-Version. Lade die Datei `…_x64-setup.exe` der neuesten Version unter [Releases](https://github.com/edwardlee23/buy-and-hold/releases) herunter und führe sie aus. Die App wird nur für deinen Account installiert, in `%LOCALAPPDATA%\Buy and Hold`; Administratorrechte sind dafür nicht nötig. WebView2 gehört zu Windows 11; wo es fehlt, lädt das Installationsprogramm es herunter.

Das Installationsprogramm hat keine Codesignatur. Deshalb hält Windows SmartScreen es möglicherweise mit der Meldung „Der Computer wurde durch Windows geschützt“ auf. Vergewissere dich, dass du es von der Releases-Seite dieses Repositorys heruntergeladen hast, und wähle dann „Weitere Informationen“ und „Trotzdem ausführen“.

Ein Steam-Web-API-Schlüssel ist optional. Ohne ihn zeigt die App deine Kollektionen, deine Wunschliste und was sie auf deinem Computer lesen kann. Mit ihm kann sie auch deine gesamte Bibliothek auflisten, dynamische Kollektionen ermitteln, dafür die Bibliotheken von Freunden abrufen und nur die Spiele zeigen, die auch von dir ausgewählte Freunde besitzen. Du bekommst einen Schlüssel unter [steamcommunity.com/dev/apikey](https://steamcommunity.com/dev/apikey) und gibst ihn unter „API-Schlüssel …“ ein. Er wird nur in der Windows-Anmeldeinformationsverwaltung gespeichert.

### Linux und macOS (experimentell)

Die [Releases](https://github.com/edwardlee23/buy-and-hold/releases) nach 1.5.0 enthalten auch Dateien für Linux und macOS. Beide sind experimentell: Sie wurden kaum ausprobiert und funktionieren vielleicht nicht. Wenn etwas nicht geht, [eröffne bitte ein Issue](https://github.com/edwardlee23/buy-and-hold/issues).

- **Linux** (x86-64): Lade die `.AppImage`-Datei herunter, mache sie mit `chmod +x` ausführbar und starte sie. Wenn sie meldet, dass sie FUSE braucht, hilft die [Anleitung von AppImage](https://docs.appimage.org/user-guide/troubleshooting/fuse.html). Bisher wurde sie nur mit Ubuntu 22.04 unter WSL ausprobiert, nicht auf einem gewöhnlichen Linux-Desktop oder einem Steam Deck. Das Kommandozeilenprogramm `bnh` ist eine eigene Datei.
- **macOS** (ab Version 14): Lade die `.app.tar.gz`-Datei für deinen Prozessor herunter (`aarch64` für Apple-Chips, `x64` für Intel) und entpacke sie. Sie wird nur automatisch gebaut und getestet: Auf einem Mac hat sie noch niemand ausprobiert. Apple hat sie nicht notarisiert, deshalb blockiert macOS sie beim ersten Mal. Wenn du ihr vertraust, erlaube sie unter „Systemeinstellungen“ > „Datenschutz und Sicherheit“ mit „Dennoch öffnen“; [Apple erklärt die Schritte und das Risiko](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac).

Die App aktualisiert sich wie unter Windows selbst; nur `bnh` für Linux musst du neu herunterladen. Deine Daten liegen unter Linux in `~/.local/share/buy-and-hold` und unter macOS in `~/Library/Application Support/buy-and-hold`. Der API-Schlüssel liegt im Schlüsselbund des Systems (Linux: Secret Service, macOS: Anmeldeschlüsselbund); unter Linux ohne Schlüsselbund vergisst die App ihn beim Schließen.

## Updates und Netzwerkverbindungen

Um nach einer neuen Version zu suchen, lädt die App höchstens einmal am Tag `latest.json` aus den GitHub Releases dieses Repositorys herunter. Unter „Einstellungen …“ kannst du das abschalten und stattdessen selbst nach Updates suchen. Die Anfrage enthält nichts über dich oder deine Bibliothek: keine SteamID, keinen Schlüssel, keine Kollektion. Ein Update wird nur installiert, wenn du dich dafür entscheidest, und erst nachdem seine Signatur geprüft wurde.

Davon abgesehen verbindet sich die App nur mit Steam:

- `store.steampowered.com` und `api.steampowered.com` für Shop-Daten, Rezensionen, Tags, Preise, die aktuelle Spielerzahl jedes Spiels, den Anteil der Spieler mit den einzelnen Errungenschaften eines Spiels, das du öffnest, dessen DLCs und ihre Namen, die Ankündigungen der Entwickler (zu einem Spiel, das du öffnest, und zu Spielen, deren letztes Update nicht in den lokalen Daten von Steam steht) und deine Wunschliste sowie, mit einem Schlüssel, deine eigenen Spiele, Errungenschaften, die Bibliotheken der Freunde, die du im Filter „Freunde“ auswählst oder die eine dynamische Kollektion nennt, und, nur wenn du diesen Filter öffnest, deine Freundesliste mit den Namen der Freunde. Die Anfragen für deine eigenen Listen enthalten deine SteamID, die zu Freunden deren SteamID, und die, die den Schlüssel brauchen, enthalten ihn, wie es die Web-API verlangt;
- die Bildserver von Steam für Titelbilder, die nicht schon im Cache von Steam auf deinem Computer liegen.

An jeden dieser Server sendet die App höchstens eine Anfrage pro Sekunde. Was sie abgerufen hat, bewahrt sie in einem Cache auf und fragt erst wieder an, wenn ein Eintrag abgelaufen ist. Telemetrie gibt es nicht.

## Kommandozeile

`bnh.exe` wird neben der App installiert. Das Programm listet deine Bibliothek so auf, wie die App sie zeigt, und nutzt dafür die von der App gespeicherten Daten: Es öffnet sie nur zum Lesen, geht nie online und ändert nie etwas. Deshalb funktioniert es auch, während die App geöffnet ist. Öffne die App einmal, bevor du es verwendest.

```
bnh list                                  # so, wie die App sie gerade zeigt
bnh list --view Backlog --tag Indie --limit 10
bnh list --my-tag "short evenings"        # ein eigener Tag
bnh list --at-target                      # Spiele der Wunschliste zum Zielpreis
bnh list --queue                          # die Spiele der Warteschlange in ihrer Reihenfolge
bnh list --wishlist --sort discount --csv --out wishlist.csv
bnh show 620                              # ein Spiel: Daten, Notiz, Preiseinträge
bnh stats --period year
bnh stats --period 2026                   # ein Kalenderjahr
bnh export --out backup.json              # die gleiche Sicherungsdatei wie aus der App
bnh accounts
```

Jede Option von `list` ersetzt nur ihren eigenen Teil dessen, was die App zeigt. `--json` und `--csv` haben in jeder Sprache englische Feldnamen; `bnh --help` listet alle Optionen auf. Der Exitcode ist 0 bei Erfolg, 1 bei einem Fehler und 2 bei falscher Verwendung.

Mit `--out` schreibt bnh die Ausgabe selbst in eine neue Datei, in UTF-8. Verwende es statt `>`: Windows PowerShell wandelt um, was ein Programm an `>` ausgibt, und beschädigt dabei chinesische, japanische und koreanische Namen.

Textwerte (Spielnamen, Tags) richten sich wie in der App nach der Sprache. In einem Skript solltest du `--lang` angeben, zum Beispiel `bnh list --json --lang en`, damit die Ausgabe gleich bleibt, wenn sich die Sprache der App ändert.

### bnh aus jedem Ordner ausführen

Das Installationsprogramm ändert deinen `PATH` nicht. Um `bnh` aus jedem Ordner auszuführen, füge den Ordner der App, standardmäßig `%LOCALAPPDATA%\Buy and Hold`, zum `Path` deines Accounts hinzu:

1. Öffne das Startmenü und suche nach „Umgebungsvariablen für dieses Konto bearbeiten“.
2. Wähle unter „Benutzervariablen“ den Eintrag `Path` und dann „Bearbeiten“. Wähle im neuen Fenster „Neu“, gib `%LOCALAPPDATA%\Buy and Hold` ein und wähle „OK“.
   Wenn es unter „Benutzervariablen“ kein `Path` gibt, wähle stattdessen dort „Neu“, gib `Path` als Namen und `%LOCALAPPDATA%\Buy and Hold` als Wert ein und wähle „OK“.
3. Schließe das Fenster mit „OK“ und öffne ein neues Terminal.

Dasselbe geht in PowerShell. Dieses Skript lässt Einträge wie `%USERPROFILE%\...` unverändert und fügt nichts hinzu, wenn der Ordner schon eingetragen ist:

```powershell
$entry = '%LOCALAPPDATA%\Buy and Hold'
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$path = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$entries = @($path -split ';' | Where-Object { $_ })
$expanded = $entries | ForEach-Object { [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') }
if ($expanded -notcontains [Environment]::ExpandEnvironmentVariables($entry)) {
    $key.SetValue('Path', ($entries + $entry) -join ';', 'ExpandString')
}
$key.Close()
```

Bei diesem Weg sehen danach gestartete Programme die Änderung erst, wenn du dich ab- und wieder angemeldet hast; über das Dialogfeld oben gilt sie in neuen Terminals sofort.

## Wo deine Daten liegen

- Der Steam-Web-API-Schlüssel liegt in der Windows-Anmeldeinformationsverwaltung unter `steam-web-api-key.buy-and-hold`. Unter „API-Schlüssel …“ kannst du ihn löschen.
- Alles andere liegt in `%LOCALAPPDATA%\buy-and-hold\data\`:
  - `cache.sqlite` und `thumbs\` sind ein Cache: Wenn du sie löschst, ruft die App die Daten neu ab.
  - `notes.sqlite` enthält die Notizen, die du geschrieben hast (Status, Tag des Durchspielens, eigene Wertung, Text), deine eigenen Tags, deine Zielpreise und deine Warteschlange. **Lösche diese Datei nicht zusammen mit dem Cache**: Sie lässt sich nicht neu abrufen.
  - `history.sqlite` enthält die tägliche Spielzeit und die für deine Wunschliste erfassten Preise. Auch vergangene Tage lassen sich nicht neu abrufen, also **lösche auch diese Datei nicht zusammen mit dem Cache**.
  - `computer-id` enthält eine Zufallszahl, an der die App erkennt, welche Spielzeit-Aufzeichnungen in einer Sicherung von diesem Computer stammen. Sie sagt nichts über dich oder den Computer aus; lass die Datei an ihrem Platz, wenn du die anderen Dateien verschiebst.
  - `settings.json` enthält die Einstellungen und Ansichten; ohne diese Datei startet die App mit den Standardeinstellungen.
  - `before-restore-<Datum-Uhrzeit>.json` ist die Kopie deiner Daten, die vor jeder Wiederherstellung gespeichert wird; lösche sie selbst, wenn du sie nicht mehr brauchst.
  - `backups\` enthält die Sicherungen, die die App selbst anlegt (siehe unten).
- Die Dateien von WebView2 liegen in `%LOCALAPPDATA%\buy-and-hold\webview\` und können gelöscht werden.
- Wenn du die App deinstallierst, bleibt all das erhalten.

### Sichern und Wiederherstellen

„Sicherung …“ speichert die Notizen, die eigenen Tags, die Zielpreise, die Warteschlange sowie die Spielzeit- und Preisaufzeichnungen aller Accounts, die Einstellungen und die Ansichten in einer Datei. Die Datei enthält keinen API-Schlüssel, aber die Steam-Account-IDs, auch die der im Filter ausgewählten Freunde, und alle Notiztexte, die du geschrieben hast: Teile sie nicht öffentlich. Kopiere die `.sqlite`-Dateien nicht, während die App läuft, denn gerade erst geschriebene Daten könnten fehlen.

Die App legt eine solche Sicherung auch selbst an, höchstens einmal am Tag und nur, wenn sich etwas geändert hat, und zwar in `%LOCALAPPDATA%\buy-and-hold\data\backups\`. Sie behält jeweils die neueste der letzten 7 Tage und der letzten 12 Monate, für die es eine gibt, dazu die größte, und löscht die übrigen. „Sicherung …“ listet sie unter „Automatische Sicherung“ auf: Wähle ein Datum und dann „Datei prüfen“. In „Einstellungen …“ kannst du das ausschalten. Diese Sicherungen liegen auf demselben Datenträger wie deine Daten. Lege deshalb ab und zu auch selbst eine an und bewahre sie an einem anderen Ort auf.

Zum Wiederherstellen wähle „Datei prüfen“, um zu sehen, was die Sicherung enthält, und dann „Wiederherstellen“:

- Notizen und Aufzeichnungen werden zusammengeführt: Nichts davon wird auf diesem Computer gelöscht. Gibt es zu einem Spiel auf beiden Seiten eine Notiz oder einen Zielpreis, bleibt der jeweils neuere Eintrag erhalten. Eigene Tags bleiben von beiden Seiten erhalten. Gelöschte Notizen, Tags und Zielpreise kommen zurück, wenn sie in der Sicherung stehen. Von den Warteschlangen eines Accounts ersetzt die neuere die andere als Ganzes. Bleibt die Warteschlange dieses Computers erhalten, verlassen sie trotzdem die Spiele, die durch das Wiederherstellen als durchgespielt oder abgebrochen gelten.
- Die Spielzeit eines anderen Computers wird getrennt von der dieses Computers geführt: Der Unterschied zwischen den Gesamtzeiten zählt nicht als gespielt.
- Die Einstellungen und Ansichten werden durch die aus der Sicherung ersetzt.

So kehrst du zum Stand vor einer Wiederherstellung zurück:

1. Schließe die App.
2. Verschiebe `notes.sqlite`, `history.sqlite` (jeweils mit den zugehörigen `-wal`- und `-shm`-Dateien) und `settings.json` aus dem Datenordner an einen anderen Ort; hebe sie vorerst auf.
3. Öffne die App und stelle die damals gespeicherte Datei `before-restore-<Datum-Uhrzeit>.json` wieder her.

## Entwicklung

Dies sind die Schritte unter Windows; was unter Linux und macOS anders ist, steht in [AGENTS.md](AGENTS.md). Du brauchst:

- Rust 1.96 oder neuer (MSVC-Toolchain)
- Node.js 24.2 oder neuer
- WebView2 (in Windows 11 enthalten)

```
npm ci
npm run tauri dev      # App starten; Änderungen am Frontend werden sofort neu geladen
npm run installer      # Installationsprogramm lokal bauen, Ausgabe in target\release\bundle\nsis\
npm run check          # alle Prüfungen, die die CI unter Windows ausführt
```

Die App schreibt nie in den Steam-Ordner. Dein Steam-Web-API-Schlüssel wird nur in der Windows-Anmeldeinformationsverwaltung gespeichert.

Das GIF oben stammt aus dem Demomodus. Das ist ein eigener Build mit dem Steam-Ordner, den Spielzeiten und den Notizen eines erfundenen Spielers zu echten Steam-Spielen. Er nutzt weder das Netzwerk noch die Anmeldeinformationsverwaltung noch deine Daten und öffnet keine Links. Im Installationsprogramm ist er nie enthalten. Die öffentlichen Shop-Daten der Spiele stehen in `demo/library.json` (`node demo/fetch-store.mjs` aktualisiert sie aus dem Steam-Shop). Das Aufnahmeskript lädt die Titelbilder vom Bildserver von Steam herunter, bevor es die Demo startet; ohne sie zeichnet die Demo eigene. So nimmst du die GIFs aller fünf READMEs neu auf, wenn sich die Oberfläche geändert hat (dafür brauchst du `ffmpeg`):

```
npm run demo                                                     # die Demo-App bauen
npm run demo:record -- --lang en --work <ein leerer Ordner>      # docs/demo.en.gif
npm run demo:record -- --lang zh-TW --work <ein leerer Ordner>   # docs/demo.zh-TW.gif
npm run demo:record -- --lang ja --work <ein leerer Ordner>      # docs/demo.ja.gif
npm run demo:record -- --lang de --work <ein leerer Ordner>      # docs/demo.de.gif
npm run demo:record -- --lang ko --work <ein leerer Ordner>      # docs/demo.ko.gif
# Die Arbeitsordner müssen außerhalb des Repositorys liegen: Die Titelbilder gehören uns nicht und dürfen nicht committet werden
```

Lies [CONTRIBUTING.md](CONTRIBUTING.md), bevor du einen Pull Request öffnest; die Regeln und den Aufbau des Repositorys findest du in [AGENTS.md](AGENTS.md) (beide auf Englisch).

## Lizenz

[MIT](LICENSE)
