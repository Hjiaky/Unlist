# Unlist

A self-hosted alternative to commercial personal-data removal services: one household runs it to discover which organizations hold its members' personal data, get that data removed, and keep it removed.

## Language

**Operator**:
The person who installs and runs an Unlist instance and acts on behalf of its **Subjects**, with their consent. One per instance, trusted fully by the **Subjects**: Unlist does not hide one **Subject**'s data from the **Operator**.
_Avoid_: User, admin, account

**Assistant**:
A program with a language model that the **Operator** connects to Unlist over MCP. It reads **Cases** and prepares drafts; it never approves or sends. Not the optional LLM, which Unlist itself asks for suggestions.
_Avoid_: Agent, bot, AI, client

**Subject**:
A person whose personal data the **Operator** wants removed. An instance holds one or more.
_Avoid_: Profile, identity, member, client

**Organization**:
Any company or body that may hold a **Subject**'s personal data, such as a shop, app, newsletter sender or **Broker**. One **Organization** is one legal entity that must answer requests (in GDPR terms, a controller); the brands and domains it runs belong to it.
_Avoid_: Service, company, controller, vendor, brand

**Broker**:
An **Organization** whose business is collecting personal data and selling, renting or publishing it, including people-search sites.
_Avoid_: Data broker site, source

**Organization List**:
A shareable file describing **Organizations** (privacy contacts, whether each is a **Broker**, request quirks), published at a URL. An instance subscribes to several and adds its own local overrides, like adblocker filter lists.
_Avoid_: Directory, database, registry, blocklist

**Listing**:
An **Organization**'s record of a particular **Subject**. In the EU/UK a **Listing** is revealed by the **Organization**'s answer to an **Access Request**.
_Avoid_: Profile, entry, hit, match

**Access Request**:
A demand, sent to an **Organization** on behalf of a **Subject**, that it disclose whether it holds a **Listing** for that **Subject** and what it contains. In the EU/UK this is a GDPR Art. 15 request; a **Removal Request** follows only where a **Listing** exists.
_Avoid_: Lookup, search, DSAR, subject access request

**Removal Request**:
A demand, sent to an **Organization** on behalf of a **Subject**, that it delete that **Subject**'s data and stop processing it. In the EU/UK this is a GDPR Art. 17 erasure request.
_Avoid_: Opt-out, deletion request, takedown

**Case**:
Everything Unlist does for one **Subject** at one **Organization**: its **Access Requests**, **Removal Requests**, the **Organization**'s answers, deadlines and re-checks. A **Case** is open, resting until its next re-check, or closed.
_Avoid_: Request (for the whole exchange), thread, ticket, job

**Suppression Record**:
The minimal note a **Broker** keeps after removing a **Subject**'s data, so it does not collect and list that **Subject** again. A **Removal Request** to a **Broker** asks for one.
_Avoid_: Blocklist entry, do-not-sell flag, opt-out record

**Supervisory Authority**:
The data-protection regulator an **Organization** answers to, such as a national data-protection authority in the EU or the UK regulator.
_Avoid_: DPA, regulator, data protection office

**Complaint**:
A submission to a **Supervisory Authority** about an **Organization** that failed to answer an **Access Request** or **Removal Request** properly or on time.
_Avoid_: Escalation, report

## German words

The interface in German uses one word for each term, in formal address ("Sie"):

| Term | German |
|---|---|
| Operator | Betreiber (in the interface mostly "Sie") |
| Assistant | Assistent |
| Subject | Person (first mention on a page: betroffene Person) |
| Organization | Organisation |
| Broker | Datenhändler |
| Organization List | Organisationsliste |
| Listing | Datensatz |
| Access Request | Auskunftsantrag |
| Removal Request | Löschantrag |
| Case | Fall |
| Suppression Record | Sperrvermerk |
| Supervisory Authority | Aufsichtsbehörde |
| Complaint | Beschwerde |
| draft, approve, discard | Entwurf, freigeben, verwerfen |
| reminder, deadline, overdue | Erinnerung, Frist, überfällig |
| reply, answer (of an Organization) | Antwort |
| re-check, resting | erneute Prüfung, ruht |
| bounce, undeliverable | kam zurück, unzustellbar |
| pushback (on an ID demand) | Widerspruch |
| ID, ID document | Ausweis, Ausweisdokument |
| web form, letter | Webformular, Brief |
| consent | Einwilligung |
| mailbox, email address | Postfach, E-Mail-Adresse |
| discovery, found in the mail | Fund, in der E-Mail gefunden |
| pursue, ignore | Fall eröffnen, ignorieren |
| evidence (in the mail) | Hinweis |
| evidence (for a Complaint) | Belege |
| local override | eigene Angabe |
| local stub | selbst angelegte Organisation |
| breach | Datenleck |
| household | Haushalt |
| Needs you | Zu erledigen |
