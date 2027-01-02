# Recorded examples

Unlist was first written in Python. These files hold what that build answered: thousands of letters, deadlines, mails, whole stories of Cases, and every page. The Rust build was compared with them until nothing differed (commit 3bfeb6c). Now they guard against changes that nobody wanted.

The scripts that made them, which some tests name (`tools/golden/cases.py` and others), and the Python build itself are in commit e500726.

After a rule or a page was changed on purpose, record again and read what changed:

```bash
UNLIST_RECORD=1 cargo test --test cases_stories --test replies_stories --test lifecycle --test deadlines --test pages --test mcp --test organizations --test letters -- --nocapture
```

A step of a story is `[minutes since the step before, name, arguments, result, digest]`. A day is an offset from today. People, Organizations, Cases and drafts are the numbers they have in the database. The result is null, the number of a sentence in `sentences` (`#3`), or what the step returned. The digest covers everything the step could have changed; a failing test prints it in full.
