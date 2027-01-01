# Optional: connect an assistant (MCP)

An AI assistant can look things up in Unlist and prepare drafts for you. You could ask it "Which Cases are overdue?", "What did we find in Robin's mail?" or "Prepare a reminder for every overdue Case".

**Unlist is complete without this.** There is nothing to switch on or off in Unlist: the assistant's program starts the connection itself, and it ends with that program. It uses the Model Context Protocol (MCP), which many assistants speak.

## What it can and cannot do

| It can | It cannot |
|---|---|
| See what needs you, Cases, deadlines, found Organizations and statistics | Approve, send or mark anything as sent |
| Search the Organization Lists | Discard or delete anything |
| Open a Case | Record an Organization's answer |
| Prepare a request, a reminder, a reply asking again, or an answer to an ID demand | Change consent, contacts or settings |

**You still approve every email in Unlist yourself.** What the assistant prepared waits under "Needs you", and the Case notes that it came through an assistant. Once 50 drafts are waiting, it cannot add more.

## What the assistant sees

- The Subjects' names, which Organizations hold their data, and the state and dates of their Cases.
- **Not** the text of replies or letters, email addresses, dates of birth, customer numbers or passwords. Replies are left out for a second reason: a stranger's email could contain hidden instructions for the assistant. Only an Organization's name can still come from such an email, shortened to one line. The worst a trick there could do in Unlist is prepare a draft you then discard.

**A cloud assistant sends what it reads to its provider.** Claude, ChatGPT and similar are someone else's computer, and nonfree services. For a household's data, use a free assistant with a model on your own machine. [goose](https://github.com/aaif-goose/goose) (Apache-2.0), for example, speaks MCP and can run local models.

**If the assistant may also run commands on the machine where Unlist runs, these limits do not hold:** it could reach the database directly. Give it this connection, not a shell.

## Connect it

Your assistant's program needs to run one command, `unlist mcp`, on the computer where your data is. Unlist may be open meanwhile, and does not have to be. Open it once before, though: the command never makes a database of its own.

Many programs take this form, with the path to your own copy of Unlist (on a Mac `/Applications/Unlist.app/Contents/MacOS/unlist`):

```json
{
  "mcpServers": {
    "unlist": {
      "command": "/path/to/unlist",
      "args": ["mcp"]
    }
  }
}
```

On Windows, write the path with two backslashes each: `"C:\\Programs\\Unlist\\unlist.exe"`. Name the program itself, not a shortcut or a script that starts it.

If you start the command by hand on Linux or macOS, it waits silently for a program to talk to it. Press Ctrl+C to leave. On Windows it ends at once, because it has no window to talk to.

**If you keep the data in another folder**, tell the command too. Most programs let you add `"env": {"UNLIST_DATA_DIR": "/your/folder"}` below `args`.

**Unlist as a server on another machine:** let the program start the command over SSH, with a key that needs no typing. Run it as the user that runs the server, so that both may use the same files:

```json
{
  "mcpServers": {
    "unlist": {
      "command": "ssh",
      "args": ["you@homeserver", "UNLIST_DATA_DIR=/your/folder unlist mcp"]
    }
  }
}
```

If the server runs in a container, the command belongs inside it: `docker compose -f /path/to/compose.yaml exec -T --user unlist unlist unlist mcp`.

Unlist opens no port for this. Whoever may run that command could already read everything in the data folder.

## If it does not work

- **"There is nothing of Unlist here yet":** open Unlist once. If you did, the command looks in another folder. It prints which one; see `UNLIST_DATA_DIR` above.
- **"made by an older version" or "a newer version":** Unlist was updated. Open it once, and start the assistant's program again. Both must use the same copy of Unlist.
- **The assistant shows no tools:** its program needs to support MCP version 2025-06-18 or newer.
- **It cannot open a Case:** Unlist's own rules apply. The Subject needs recorded consent, and the Organization a confirmed contact. The assistant is told the reason.
- **Anything else:** the command prints errors to its standard error, which most programs show in a log.
