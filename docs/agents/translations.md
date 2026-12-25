# Two languages in the interface

The interface is in English and German and follows the browser; there is no setting. English is what the code says, German lives in one catalogue per app.

## Marking texts

- **Templates:** `{% load i18n %}`, then `{% translate "Save" %}`, or `{% blocktranslate trimmed with name=subject.name %}…{{ name }}…{% endblocktranslate %}` for anything with values or links inside. `count` and `{% plural %}` replace the `pluralize` filter. Keep whole sentences together, with their tags (`<strong>`, `<a href="{{ url }}">`): German word order differs, so never join a sentence from pieces. Get a URL with `{% url … as url %}` first.
- **Python:** `from django.utils.translation import gettext as _` and `_("{name} is deleted.").format(name=…)`, never an f-string inside. Class attributes and constants (form labels, `TextChoices`) need `gettext_lazy as _`. Counts: `ngettext("{n} Case opened.", "{n} Cases opened.", n).format(n=n)`.
- **Sentences kept in the database** (a Case's history): `T("…{date}…", date=day)` from `unlist/core/texts.py`. It is stored as it is and shown in the reader's language.
- **Dates:** `{% load dates %}` and `{{ x|day }}`, `|short`, `|weekday`, `|day_month`, `|month`, `|time`, `|short_time`; in Python `texts.show(day, "day")`. Never `|date:"j F Y"`. Machine dates (`Y-m-d`) stay.
- **Not translated:** letters and Complaints (they have their own language), names, `code`, log lines, commands, the Assistant connection, and what the lists or an Organization wrote. Where a page shows English on purpose, set `translate="no" lang="en"` on the element. In Python, `# not shown` on the line marks a text no person sees.

## The German

- Words: the table in `GLOSSARY.md`. One word per term, "Sie", short sentences, no exclamation marks. Buttons say what they do ("Fall eröffnen", "Als gesendet markieren").
- Meaning before wording: say what the English says about what Unlist does and does not do, above all about sending, approving and deleting.
- Quotes „…“, dates "25. Dezember 2026", "E-Mail", "z. B.".
- Watch cases and genders around values: `{name}` cannot be inflected, so write around it ("Fall für {name}", "Entwurf ({kind})").

## The tool

`python tools/translations/catalog.py <app>` updates `unlist/<app>/locale/de/LC_MESSAGES/django.po` and compiles the `.mo` beside it; `--missing` lists what has no German, `--unmarked` lists texts nobody marked. Commit both files. The tests in `unlist/core/test_translations.py` fail on an unmarked or untranslated text and on a lost value.
