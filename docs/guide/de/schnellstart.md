# Schnellstart

[English: install and run](../install.md)

Unlist hilft Ihnen und Ihrem Haushalt herauszufinden, welche Unternehmen persönliche Daten über Sie haben, und diese höflich um Auskunft und Löschung zu bitten. Grundlage sind Ihre eigenen Rechte nach der DSGVO (und, im Vereinigten Königreich, der UK GDPR). Unlist ist **kein Rechtsrat** und keine Anwaltskanzlei (siehe [Rechtliches](rechtliches.md)).

Wer Unlist betreibt, heißt hier **Betreiber**. Die Menschen, für die er handelt, heißen **betroffene Personen**, in Unlist kurz „Person“. Ein Unternehmen, ein Verein oder eine Behörde mit Daten über sie heißt **Organisation**.

Unlist ist auf Deutsch, wenn Ihr Browser oder, bei der Anwendung, Ihr Rechner Deutsch vor Englisch stellt. Die Briefe an Organisationen haben ihre eigene Sprache. Meldungen im Protokoll und in der Befehlszeile bleiben englisch.

## Die Anwendung

Unlist ist ein Programm mit eigenem Fenster für Windows, macOS und Linux. Es arbeitet, solange es geöffnet ist.

**Es gibt noch keine Veröffentlichung.** Bis dahin bauen Sie Unlist selbst ([README, englisch](../../../README.md#build-it-yourself)) oder nutzen den [Server](#der-server-für-den-haushalt). Sobald die erste Version erschienen ist, laden Sie sie von der [Seite der Veröffentlichungen](https://github.com/Hjiaky/Unlist/releases) herunter, zusammen mit der Datei `SHA256SUMS`.

### Den Download prüfen

Eine **Prüfsumme** ist eine kurze Zahl, die aus einer Datei berechnet wird. Stimmt Ihre mit der in `SHA256SUMS` überein, ist die Datei unverändert angekommen.

- Windows (PowerShell): `Get-FileHash .\<Dateiname>`
- macOS (Terminal): `shasum -a 256 <Dateiname>`
- Linux: `sha256sum -c SHA256SUMS --ignore-missing` (vergleicht selbst und meldet `OK`)

Groß- und Kleinschreibung spielt beim Vergleich keine Rolle.

### Beim ersten Öffnen

Unlist ist **nicht signiert**: Das Projekt kauft kein Zertifikat, das Windows und macOS den Hersteller nennt. Beide warnen deshalb. Das heißt nur, dass sie den Hersteller nicht kennen.

- **Windows:** Zip entpacken, `Unlist.exe` öffnen. Bei „Der Computer wurde durch Windows geschützt“ auf **Weitere Informationen** und dann **Trotzdem ausführen** klicken. Windows braucht Microsofts **WebView2** (Teil von Windows 11 und fast jedem Windows 10, keine freie Software).
- **macOS** (Apple-Prozessor): Entpacken, `Unlist.app` nach „Programme“ ziehen und einmal öffnen. macOS lehnt ab. Dann **Systemeinstellungen → Datenschutz & Sicherheit**, unten **Dennoch öffnen**. Das Fenster zeigt Apples WebKit an, ebenfalls keine freie Software.
- **Linux** (Debian, Ubuntu ab 22.04): `sudo apt install ./unlist_<Version>_amd64.deb`. Das bringt das freie WebKitGTK mit. Für andere Linux-Systeme gibt es ein `.tar.gz`; unter Fedora vorher `sudo dnf install webkit2gtk4.1`, dann entpacken und `bin/unlist` starten.

Wer das nicht möchte, nutzt den Server und irgendeinen Browser.

## Der Server für den Haushalt

Der Server läuft auf einem Rechner durchgehend, und alle im Heimnetz öffnen ihn im Browser. Mit Docker und dem Compose-Plugin:

```sh
git clone https://github.com/Hjiaky/Unlist.git
cd Unlist
docker compose up -d --build
docker compose logs unlist
```

Das Protokoll zeigt eine Zeile mit `create the account at http://localhost:8000/setup/...`. Öffnen Sie diese Adresse und legen Sie das Betreiber-Konto an (Passwort mindestens 12 Zeichen). Von einem anderen Gerät ersetzen Sie `localhost` durch den Namen oder die IP-Adresse des Rechners. Der Code in der Adresse ändert sich bei jedem Start.

Die Verbindung ist **unverschlüsselt (HTTP)**. Das ist in einem vertrauenswürdigen Heimnetz vertretbar, aber nicht über das Internet. Leiten Sie Port 8000 nicht am Router weiter. Für HTTPS siehe [Reverse-Proxy (englisch)](../install.md#behind-your-own-https-proxy).

Ohne Container geht es mit `unlist serve`. Unter Windows heißt der Befehl `.\unlist-cli serve`, ausgeführt im Ordner des Downloads.

Passwort ändern:

```sh
docker compose exec --user unlist unlist unlist password
docker compose restart unlist
```

## Wo Ihre Daten liegen

| | Datenordner | Schlüssel |
|---|---|---|
| Windows | `%LOCALAPPDATA%\Unlist\data` | `%APPDATA%\Unlist\unlist.key` |
| macOS | `~/Library/Application Support/Unlist/data` | `~/Library/Application Support/Unlist/unlist.key` |
| Linux | `~/.local/share/unlist` | `~/.config/unlist/unlist.key` |
| Container | `./data` | `./key/unlist.key` |

Der **Schlüssel** verschlüsselt gespeicherte Postfach-Passwörter und den Schlüssel für ein Sprachmodell. Er liegt bewusst nicht im Datenordner. Heben Sie eine Kopie getrennt auf. Geht er verloren, geben Sie nur diese Passwörter neu ein.

Geht etwas schief, hilft das Protokoll: bei der Anwendung die Datei `unlist.log` im Datenordner, beim Server `docker compose logs unlist`. Nehmen Sie persönliche Daten heraus, bevor Sie es weitergeben.

## Erste Schritte

1. **Person hinzufügen**: Name, Wohnland (es bestimmt die zuständige **Aufsichtsbehörde**), eine E-Mail-Adresse. Bei Kindern: Geburtsjahr und wer die elterliche Sorge hat.
2. **Einwilligung festhalten.** Vorher erstellt Unlist nichts. Bei Kindern willigt ein Elternteil ein; ab 12 Jahren sollte das Kind selbst einbezogen werden.
3. **E-Mails importieren.** Unlist erkennt Unternehmen daran, wer der Person geschrieben hat.
   - **Gmail:** Auf `takeout.google.com` alles abwählen, nur **Mail** auswählen, den Export erstellen (es kann Stunden oder Tage dauern), entpacken und die Datei mit der Endung `.mbox` aus `Takeout/Mail/` hochladen.
   - **Andere Anbieter:** Die meisten E-Mail-Programme können einen Ordner als mbox speichern, zum Beispiel Thunderbird mit dem Zusatz ImportExportTools NG.
   - **Outlook.com und Microsoft 365** gehen nur über eine Datei.
4. **Gefundene Organisationen ansehen.** Bestellungen und Rechnungen stehen vor Konto-Mails und Newslettern. Wählen Sie aus, welche Sie anschreiben oder ignorieren.
5. **Entwürfe prüfen und freigeben.** **Jede E-Mail im Namen einer Person wartet auf Ihre Freigabe.** Ohne Postfach-Verbindung versendet Unlist nichts selbst: Sie senden die E-Mail aus dem Postfach der Person (`.eml`-Datei oder `mailto:`-Link) und drücken dann „Als gesendet markieren“ mit dem **echten Absendedatum**. Ab diesem Datum läuft die Frist.
6. **Antworten einspielen:** als `.eml` beim Fall hochladen oder später erneut importieren. Unlist schlägt vor, was die Antwort bedeutet; **Sie bestätigen**.
7. **Fristen:** Unternehmen haben **einen Monat**. Nach der Frist plus 3 Tagen bereitet Unlist eine **Erinnerung** vor, danach den Entwurf einer **Beschwerde**. Die reicht die betroffene Person **selbst** bei ihrer Aufsichtsbehörde ein.

Alles Weitere steht in [First run](../first-run.md) (englisch).

## Sicherung und Aktualisieren

**Sicherung:** „Einstellungen“ → „Sicherung“ → „Sicherung herunterladen“. Sie enthält die Daten des Haushalts, aber **nicht** den Schlüssel. Bewahren Sie sie verschlüsselt und privat auf. Mit ihr ziehen Sie auch von der Anwendung auf einen Server um. Mehr dazu: [Backup and restore](../backup.md) (englisch).

**Aktualisieren:** Unlist sucht nie von sich aus nach neuen Versionen. Der Knopf „Nach Updates suchen“ in den Einstellungen fragt GitHub, einen unfreien Dienst. Machen Sie zuerst eine Sicherung, ersetzen Sie dann das Programm (Container: `git pull` und `docker compose up -d --build`). Die Daten bleiben.

## Probleme melden

<https://github.com/Hjiaky/Unlist/issues>. Bitte **keine persönlichen Daten** in ein Ticket schreiben (keine echten Namen, Adressen oder Aktenzeichen).
