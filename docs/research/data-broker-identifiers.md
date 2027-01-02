# Data brokers and the identifiers they know people by

Research on the question: *how do data brokers work, which data do they use to recognise a person, and can data be deleted that is not directly linked to somebody's email address or name?* Checked on **2027-01-01**. Builds on [eu-uk-brokers.md](eu-uk-brokers.md), [gdpr-request-requirements.md](gdpr-request-requirements.md) and [organization-lists.md](organization-lists.md) and does not repeat them.

**This is a factual summary for software design, not legal advice.**

## Answer

1. **The question makes sense.** A large part of the trade never stores a name. It files people under a number: the advertising ID of a phone, a cookie number, a scrambled ("hashed") email address, the ID of a television. In the EU and the UK such a record can be personal data, and the rights to access, objection and deletion apply to it.
2. **A request with a name and an email address mostly fails there.** An open-source project that emails brokers keeps a list of 1,642 companies and has marked 250 of them as recognising people only by such numbers `[read]`. They answer "we cannot find you".
3. **The person can supply the number.** Art. 11(2) and 12(2) GDPR say so, and the European Data Protection Board (EDPB) names the cookie identifier as exactly the information to give `[read]`.
4. **It does not make sense as the main way to get rid of the data.** One has to find the right number, ask company by company, and often prove that the number is one's own. New data arrives every day while the phone keeps its ID, and buyers of copies are usually unknown.
5. **Cutting the source achieves more in two minutes** than many requests: delete the advertising ID (Android), forbid tracking (iPhone), take the location permission away from apps that do not need it.
6. **A request with an identifier has a real danger.** It can join, for the first time, a nameless movement trail to a name. Some companies even demand a full name, a postal address or a signed statement along with the ID.
7. **Where requests by name do work and matter:** address traders, credit agencies, people-search sites, loyalty programmes, and ID companies that work with hashed email addresses. These never need to have written an email to the person, so Unlist does not find them today.
8. **For Unlist**, the best next steps are small: do not send name and email to companies that cannot match them, follow the chain of sources and recipients that answers reveal, offer a short list of brokers to start with, and ship one plain guide page. Unlist should not store advertising IDs.

### Where the idea holds and where it does not

| Idea | Verdict |
|---|---|
| "Brokers hold data about me that is not under my name or email" | True. This is the normal case in advertising and location data. |
| "The law covers that data too" | True in most cases in the EU and UK (section 4). Whether it is personal data depends on what the company holding it can do with it. |
| "I can have it deleted by giving the identifier" | True in law, uneven in practice (section 5). |
| "I can find out every company that has my identifier" | No. Recipients can be asked for, but the trail ends at brokers and buyers who kept no record, sit outside Europe, or do not answer. |
| "I could ask a location broker to delete everything near my home" | Do not. It would hand over the name and the home address, which is the very link that was missing. |
| "If I delete the advertising ID, the old data is gone" | No. New data can no longer be joined to the old ID; old data stays where it is until it expires or is deleted on request. |

## How to read this file

| Tag | Meaning |
|---|---|
| `[read]` | I opened and read the document itself on 2027-01-01: EDPB and CNIL (French authority) documents, specifications and code on GitHub, Android and Apple developer documentation, and files of this repository. |
| `[search]` | Known only from a search engine's summary of the page. The page itself could not be opened. Wording may be paraphrased, and the summary can be wrong. |
| `[delistd]` | Read in the data file of [Delistd](https://github.com/drumandbytes/delistd) (MIT, commit `461beea`, 2026-12-31), an open-source tool that emails brokers. It records what companies answered and what their policies say. A second-hand source: I did not open the company pages. |
| `[D]` | Contact from the company's record in `datenanfragen/data` (CC0, commit `188698c`, 2026-12-25), read in a clone. Not checked on the company's page. |
| `[repo]` | Established in the other research files of this folder, which read the GDPR text on EUR-Lex. |
| `[memory]` | From general knowledge, not confirmed in this session. |
| `[analysis]` | My own reasoning. |

**Important limit:** the investigators' site (netzpolitik.org), media.ccc.de, EUR-Lex, curia.europa.eu, ico.org.uk, legislation.gov.uk and all company pages could not be opened from this session. See "Could not verify".

## 1. How the trade works

**The short version.** An app or a website needs money. It builds in a piece of code from an advertising company. That code sends out a few facts each time an ad space is free: which app, which phone model, roughly or exactly where, and a number that stands for the person. Hundreds of companies can receive this. Some only want to place an ad. Others keep the facts, join them by the number, and sell them.

### The routes

| Route | What happens | Who decides about the data (the "controller", who must answer requests) |
|---|---|---|
| **Advertising code in apps (SDKs)** | The app maker builds in a ready-made component. It reads the advertising ID and, where allowed, the location, and sends them to its own maker. | The app maker, and usually the maker of the component for what it does with the data. The French authority says the duties bind every link in the chain, "the app publisher or the third parties to which the data are passed, for example advertising partners (...), data brokers" (my translation) `[read]` [CNIL, location rules for apps](https://www.cnil.fr/fr/geolocalisation-applications-mobiles-quelles-regles). |
| **Ad auctions (real-time bidding)** | When a page or app opens, an auction house sends a "bid request" to many buyers within a fraction of a second. The standard has fields for the advertising ID (`ifa`), IP address, latitude and longitude with accuracy in metres, postcode, phone model, the auction house's and the buyer's own user number, IDs from third parties (`eids`) and the consent string `[read]` [OpenRTB 2.6](https://github.com/InteractiveAdvertisingBureau/openrtb2.x/blob/main/2.6.md), sections 3.2.18 to 3.2.28. Losing bidders have seen the data too. | Site or app, auction houses and bidders, each for its part and partly jointly. The CNIL found the French company Criteo to be a controller jointly with advertisers, publishers and auction platforms (Art. 26 GDPR) `[read]` [EDPB summary](https://www.edpb.europa.eu/system/files/2023-08/fr_external_summary_final_decision_art_60.pdf). |
| **Cookies and "cookie matching"** | Each advertising company stores its own number in the browser. Two companies compare numbers and can then join their data. OpenRTB expects the buyer's number to come from such an "ID sync" `[read]`. | Each company for its own cookie, jointly with the site that lets it in. |
| **Login-based IDs** | A site turns the email address or telephone number typed at login into a fixed code. Every site that does the same gets the same code, so a person is recognised across sites and devices without cookies. | For the European version EUID: the site or advertiser, and The Trade Desk as "rule owner", jointly for creating the ID `[read]` [EUID publisher information](https://github.com/European-Unified-ID/EUID-docs/blob/main/docs/legal/euid-participant-information-publishers.md). |
| **Loyalty programmes** | The card number joins purchases in different shops to a known customer. | The programme, and the shop for its own sales. PAYBACK says that it does not sell data or pass it on within its partner network `[search]` [PAYBACK](https://www.payback.de/info/datenschutz-paybackde); not checked independently. |
| **Address traders, people search** | Names, addresses, birth years from directories, competitions, customer lists, public registers. In the UK anyone may buy a copy of the open electoral register `[search]` [gov.uk](https://www.gov.uk/electoral-register/opt-out-of-the-open-register). | The trader. Works by name, so normal requests work. |
| **Credit agencies** | Payment experience reported by banks and shops, joined by name, address and date of birth. | The agency, and the reporting company for its report. Normal requests work; true entries are rarely deleted. |
| **Marketplaces** | A platform where sellers offer data sets and buyers get samples. | Contested. The Berlin authority took the preliminary view that the GDPR probably does not apply to the marketplace Datarade, because it only brings buyers and sellers together `[search]` [netzpolitik.org, overview](https://netzpolitik.org/2024/databroker-files-die-grosse-datenhaendler-recherche-im-ueberblick/). The seller is a controller in any case. |
| **Buyers** | Advertisers, investors, researchers, market analysts, and states. | The buyer, as soon as it can single people out. |

### What this means for somebody who wants to be deleted

- **There are two worlds.** One knows a name (address trade, credit agencies, loyalty cards). The other knows a number (apps, auctions, cookies, location). A request must use the key of the world it goes to.
- **Bridges exist between the two.** A hashed email address is one. The CNIL describes how an advertising ID gets tied to name, address and email when the person logs in or buys something `[read]` [CNIL opinion 2020-137, p. 4](https://www.cnil.fr/sites/default/files/2025-07/deliberation_ndeg_2020-137_du_17_decembre_2020.pdf).
- **Copies multiply.** Deletion at one broker does not pull back what was sold before. Art. 19 GDPR obliges the company to tell its recipients, "unless this proves impossible or involves disproportionate effort" `[repo]`.

## 2. What the Databroker Files showed

All numbers in this section come from search summaries of the investigators' own articles. I could not open the articles, and I could not watch the talk or find a transcript.

| When | Finding | Source |
|---|---|---|
| July 2024 | netzpolitik.org and Bayerischer Rundfunk got about **3.6 billion location points from Germany** with up to 11 million device identifiers, from about two months at the end of 2023, free of charge as a sample. The seller was the US company Datastream Group (today Datasys), found through the Berlin marketplace Datarade. Some identifiers and times were wrong, so the true number of phones is lower. | `[search]` [first article](https://netzpolitik.org/2024/databroker-files-firma-verschleudert-36-milliarden-standorte-von-menschen-in-deutschland/) |
| January 2025 | A second sample, from summer 2024: about **380 million points from 137 countries, tied to about 40,000 apps**. Named apps include Wetter Online, Kleinanzeigen, Focus Online, Flightradar24, Candy Crush, Grindr and Hornet. The apps asked denied business with the seller. Records carried time, phone model, operating system and advertising ID. | `[search]` [40,000 apps](https://netzpolitik.org/2025/databroker-files-neuer-datensatz-enthuellt-40-000-apps-hinter-standort-tracking/) |
| 2025 | The seller said the German data came from **Eskimi**, an advertising company in Vilnius. Eskimi denies any business with it. The investigators point to close ties between Eskimi and a broker called **Redmob**. | `[search]` [EU company](https://netzpolitik.org/2025/databroker-files-diese-eu-firma-soll-standortdaten-aus-deutschland-verkauft-haben/) |
| November 2025 | Together with Le Monde and others: about 2,000 points from 264 phones inside the European Commission's headquarters and about 5,800 from 756 phones in the European Parliament. The team now holds more than **13 billion** points. | `[search]` [EU staff](https://netzpolitik.org/2025/databroker-files-datenhaendler-verkaufen-metergenaue-standortdaten-von-eu-personal/) |

**Could the French authority repeat it?** Yes. Its laboratory got a free sample presented as anonymous, with about 100 million points and five million identifiers from one week, and could estimate home and workplace for nearly all of about 800,000 phones it examined `[search]` [CNIL laboratory](https://linc.cnil.fr/geo-trouve-tous-la-reidentification-des-donnees-de-la-theorie-au-cas-pratique). In July 2026 the CNIL wrote that such databases reveal movement trails "in breach of the data protection rules", and that "a few location points are often enough to recognise an individual" (my translation) `[read]` [CNIL](https://www.cnil.fr/fr/geolocalisation-applications-mobiles-quelles-regles).

### What authorities did since

| Authority | Step | Status |
|---|---|---|
| North Rhine-Westphalia | Told **Wetter Online** to stop passing on exact locations for lack of a valid legal basis; the practice ended. A fine procedure was opened in 2026. | No fine found `[search]` [article 2025](https://netzpolitik.org/2025/databroker-files-wetter-online-zieht-konsequenzen/), [article 2026](https://netzpolitik.org/2026/wegen-handy-standortdaten-wetter-online-droht-bussgeld/) |
| Hamburg | Examined a dating app (Lovoo, according to netzpolitik.org) after the reports; the information given did not match the real data flows. | Fine open `[search]` [annual report 2025](https://datenschutz-hamburg.de/fileadmin/user_upload/HmbBfDI/Datenschutz/Taetigkeitsberichte_Datenschutz/Taetigkeitsberichte_PDF/34._Taetigkeitsbericht-Datenschutz_2025.pdf), [article](https://netzpolitik.org/2026/nach-unseren-recherchen-datenschutzbehoerde-findet-gravierende-verstoesse-bei-bekannter-dating-app/) |
| Berlin | Datarade: GDPR probably not applicable (above). **Adsquare**: after an on-site inspection, breaches found because valid consent could often not be shown. This followed an earlier report of 2023, not the Databroker Files. | `[search]` [article](https://netzpolitik.org/2025/nach-unserer-berichterstattung-datenschutzbehoerde-findet-verstoesse-bei-berliner-werbefirma/) |
| France | Rules for app makers and a page for the public, 7 July 2026. | `[read]` [rules](https://www.cnil.fr/fr/geolocalisation-applications-mobiles-quelles-regles), [public page](https://www.cnil.fr/fr/geolocalisation-applications-mobiles-proteger-vos-donnees) |
| Norway | Received the breach notice of Unacast, parent of the location broker **Gravy Analytics**, whose files were stolen (January 2025). | `[search]` [The Record](https://therecord.media/location-data-broker-gravy-breach) |
| USA (FTC) | Final orders against Gravy Analytics/Venntel and Mobilewalla, January 2025: limits on selling sensitive locations; Mobilewalla may not collect data from ad auctions for other purposes. | `[search]` [FTC](https://www.ftc.gov/news-events/news/press-releases/2025/01/ftc-finalizes-order-prohibiting-gravy-analytics-venntel-selling-sensitive-location-data) |
| Austria, Mecklenburg-Vorpommern, federal Germany | Reviews of police or ministries that bought such data, and a warning by the federal commissioner in December 2026. | No outcome found `[search]` [article](https://netzpolitik.org/2026/bundespolizei-bfdi-warnt-vor-ueberwachung-mit-kommerziellen-handy-standortdaten/) |

I found no decision against Datastream/Datasys, Eskimi or Redmob by a European authority. That is an absence in search results, not proof.

## 3. Identifiers that stand for a person without a name

"In a request?" means: does it help the company find the record, and is it wise to give it?

| Identifier | What it is | Where a person sees their own | How long it lives | Who uses it | In a request? |
|---|---|---|---|---|---|
| **Android advertising ID** (AAID, GAID) | A number per phone for advertising, from Google Play services | Settings > Privacy > Ads (names differ by maker) | Until reset or deleted. After deletion apps get only zeros `[read]` [Google](https://support.google.com/googleplay/android-developer/answer/6048248?hl=en) | Apps, ad code, auctions, location brokers | Yes, it is the key. Read the warning in section 5 first |
| **Apple advertising ID** (IDFA) | The same on iPhone and iPad | Not shown in the settings; only an app can show it, and only if allowed to track `[search]` | Apps get zeros unless the person allowed tracking for that app (since iOS 14.5) `[read]` [Apple](https://developer.apple.com/documentation/adsupport/asidentifiermanager/advertisingidentifier) | Apps that got permission | Rarely possible. Who always declined has little to ask about |
| **Cookie and partner IDs** | A number each company stores in the browser | Browser settings or developer tools, per company domain | Set by each company; gone when cookies are cleared. Criteo says it keeps data for 13 months `[search]` [Criteo](https://www.criteo.com/privacy/). Firefox and Safari block most third-party cookies `[memory]` | Ad companies, auction houses, audience sellers | Yes. Easiest through the company's own page in the same browser, which reads the cookie itself |
| **Consent string** (TCF "TC String") | A code that records what was clicked in a cookie banner. It holds no number for the person, but it travels with one `[read]` [specification](https://github.com/InteractiveAdvertisingBureau/GDPR-Transparency-and-Consent-Framework/blob/master/TCFv2/IAB%20Tech%20Lab%20-%20Consent%20string%20and%20vendor%20list%20formats%20v2.md) | In the browser storage of each site | Until the banner asks again | Everybody in the auction | No use as a key. Useful as evidence of a refusal |
| **Hashed email or telephone number** | The address run through a fixed formula. The same address always gives the same code; UID2's own guide shows the worked example `[read]` [UID2](https://github.com/IABTechLab/uid2docs/blob/main/docs/getting-started/gs-normalization-encoding.md) | Nobody shows it; it can be calculated | As long as the email address is used | Login IDs, list matching on social networks, LiveRamp, many shops | **Yes.** The plain address is enough, because the company can calculate the code. But a company that held only the code then learns the address and the name behind it |
| **"Universal" IDs**: UID2, EUID, ID5, RampID, netID | IDs shared by many companies. UID2 and EUID come from email or telephone number `[read]`; netID comes from a login `[search]` | Not shown. UID2 and EUID have central opt-out pages (section 6) | UID2 and EUID last as long as the address behind them | Shops, publishers, ad buyers | By email address for UID2/EUID and LiveRamp. ID5's own opt-out tool works in the browser `[search]` |
| **Utiq** | A number made with the help of the telephone company from the internet connection, after consent | At Utiq's "consenthub" | "martechpass" 90 days `[search]` [Utiq docs](https://docs.utiq.com/docs/utiq-technology) | Publishers and advertisers, several EU countries and the UK | Not by letter. Utiq says people must use the consenthub themselves `[search]` |
| **IP address** | The number of the internet connection | Any "what is my IP" page; the router | Hours to months, set by the provider. Shared by a household, on mobile networks by many people | Everyone; also for rough location and for televisions | Weak key. Gives away the connection; only if a company asks and it matters |
| **Device fingerprint** | Recognising a device by its mix of browser, system, screen, time zone | Cannot be seen in a usable form | Changes slowly and cannot be reset | Fraud prevention, some advertising | No. The EDPB counts it as identifying all the same (section 4) |
| **Location trail** | Points with times. Night and working hours show home and workplace | Not visible. Only the phone's own history | As long as the broker keeps it | Location brokers, states, investors | **Never offer it.** It proves who you are and adds the missing name |
| **Name, postal address, date of birth** | The classic key | Known | Years | Address trade, credit agencies, people search | Yes, name and address are needed there. Date of birth only when asked |
| **Customer and loyalty card number** | A key of one company | Card, app, invoice | As long as the account | That programme and its partners | Yes, harmless, because the company issued it. Unlist stores these already |
| **Television** | An advertising ID of the TV plus viewing data from picture recognition (ACR) | TV settings, differs by maker | Until reset | TV makers, Samba TV, LG Ad Solutions | By the maker's form. LG's advertising arm compares the current IP address `[delistd]` |
| **Vehicle** | The vehicle number (VIN), SIM card, location | Registration document | Life of the car | Maker, insurer, fleet operator, services | To the maker and insurer, yes. The CNIL says vehicle location is personal data once the vehicle can be tied to a person through the VIN, registration or contract; whether the VIN alone is, depends on who holds it (C-319/22, para. 49) `[read]` [CNIL recommendation, June 2026, p. 8](https://www.cnil.fr/sites/default/files/2026-06/recommandation_utilisation_de_donnees_de_localisation.pdf) |

**Shared devices.** A television, an IP address or a family tablet stands for a household. An answer can then reveal what somebody else in the household watched or searched. That is a reason for Unlist to keep such requests out of its automatic steps `[analysis]`.

## 4. What the law says

### Is it personal data?

- **Online identifiers count.** Art. 4(1) GDPR lists "an identification number, location data, an online identifier" as ways in which a person can be identified `[read]`, quoted in EDPB 01/2022. Recital 30 names IP addresses and cookie identifiers, and Recital 26 names "singling out" as a means of identifying `[memory]` for the wording.
- **A name is not needed.** To identify means "to distinguish them from others within a given context, consequently making it possible to treat them differently" (EDPB Guidelines 02/2026 on anonymisation, para. 19) `[read]` [PDF](https://www.edpb.europa.eu/system/files/2026-07/edpb_guidelines_202602_anonymisation_v1_en_0.pdf). Example 6 there is this trade: an advertising company that gets only pseudonyms made from fingerprints, without names, IP or email addresses. The people are "identified or identifiable from its perspective". Example 15 covers location tracks: home and work can be read from them. These guidelines are a consultation version of 7 July 2026, not final.
- **Court of Justice:**
  - *Breyer*, C-582/14 (2016): a changing IP address can be personal data for a website operator that has legal means to have the person identified `[search]`.
  - *IAB Europe*, C-604/22 (7 March 2024): the consent string is personal data where it can be tied to an identifier such as the IP address; the industry body is jointly responsible for the string `[search]` [EUR-Lex](https://eur-lex.europa.eu/eli/C/2024/2907/oj/eng). The Brussels Market Court confirmed this on 14 May 2025, but did not extend it to the ad auctions themselves `[search]` [Belgian authority](https://www.dataprotectionauthority.be/citizen/the-market-court-rules-in-the-iab-europe-case).
  - *EDPS v SRB*, C-413/23 P (4 September 2025): data under a pseudonym are not personal data for everybody in every case; it depends on what the holder can reasonably do `[search]` [EUR-Lex](https://eur-lex.europa.eu/eli/C/2025/5551/oj/eng). The EDPB reads it narrowly: if the data can be passed on to somebody who can identify the person, they are personal data for that transfer and indirectly also for the one who passes them on (Guidelines 02/2026, para. 21, citing paras. 84 and 85 of the judgment) `[read]`.
  - I found no newer judgment on advertising identifiers `[search]`.
- **Authorities agree for advertising.** The CNIL calls an advertising ID an identifier in this sense `[read]` [opinion 2020-137](https://www.cnil.fr/sites/default/files/2025-07/deliberation_ndeg_2020-137_du_17_decembre_2020.pdf). In the Criteo case it held that the company could re-identify people by reasonable means although it did not hold their identity `[read]`. The French Conseil d'État dismissed Criteo's appeal on 4 March 2026 (no. 482872) `[search]` [decision](https://www.conseil-etat.fr/fr/arianeweb/CE/decision/2026-03-04/482872).
- **A change is being discussed.** The EU Commission proposed in the "Digital Omnibus" to narrow the definition. The EDPB and EDPS asked lawmakers not to adopt this (Joint Opinion 2/2026, paras. 11 to 21) `[read]` [PDF](https://www.edpb.europa.eu/system/files/documents/2026-02/edpb_edps_jointopinion_202602_digitalomnibus_en.pdf). The Council's position of 21 October 2026 dropped the narrower definition; Parliament had no position yet `[search]` [analysis of the mandate](https://euinternetpolicy.wordpress.com/2026/10/23/the-councils-digital-omnibus-mandate-what-it-would-change-in-the-gdpr/). Until something is adopted, today's law applies.

### "We cannot identify you"

- **The rule.** If a company shows that it cannot identify the person, Arts. 15 to 20 do not apply, *unless* the person "provides additional information enabling his or her identification" (Art. 11(2)). It may not refuse the request unless it *demonstrates* that it cannot identify the person (Art. 12(2)) `[repo]`.
- **Advertising companies can hardly use Art. 11 at all.** EDPB Guidelines 01/2022 on access, Example 11 (after para. 61): a company that shows behavioural advertising through cookies can find the profile on the device, so it "should then also be able to precisely identify Mr. X to grant him access". The case "would not fall within the scope of Art. 11". If he writes by email or post, the company must ask for additional information, which "will be the cookie identifier stored in the terminal equipment" `[read]` [PDF](https://www.edpb.europa.eu/system/files/2023-04/edpb_guidelines_202201_data_subject_rights_access_v2_en.pdf).
- **What the company must do:** tell the person which information it needs (para. 68), not ask for more than necessary, and use what it gets "strictly" for the request (para. 65). Companies with data under pseudonyms can set up a procedure for it (para. 69). Data that can be linked because the person gives the identifier are covered by the request (para. 45) `[read]`.
- **Pseudonyms.** EDPB Guidelines 01/2025, paras. 77 to 79: who can give the pseudonym *and proof that it is theirs* gets the rights, and the company should explain how to obtain the pseudonym `[read]` [PDF](https://www.edpb.europa.eu/system/files/2025-01/edpb_guidelines_202501_pseudonymisation_en.pdf). This is the consultation version of January 2025; the EDPB's page still offers no final one `[read]`.

### Which rights

| Right | Article | What it gives here |
|---|---|---|
| Access, with a copy | 15(1), 15(3) | Includes the identifiers themselves: they are data about the person, and the request covers everything unless narrowed `[analysis]` on `[repo]` |
| Recipients by name | 15(1)(c) | C-154/21 *Österreichische Post*: the actual recipients, unless impossible or the request is manifestly unfounded or excessive. A large number of recipients alone is no excuse (EDPB 01/2022, para. 117 and footnote 72) `[read]` |
| Source | 15(1)(g) | "Any available information" on where the data came from, if not from the person `[repo]` |
| Being told without asking | 14 | Applies to companies that got the data elsewhere. For cookies read directly by the company, the CNIL applied Art. 13 instead (Criteo) `[read]` |
| Objection to direct marketing | 21(2), 21(3) | Absolute, no reasons, includes profiling for it `[repo]`. Online, the objection may also be made "by automated means using technical specifications" (Art. 21(5)) `[memory]` for the wording |
| Withdrawing consent | 7(3) | Most of this trade rests on consent, so this is the strongest lever `[analysis]` |
| Deletion | 17(1) | Hiding ads is not enough. Criteo had only stopped showing personalised ads "without effectively deleting the data" and was fined EUR 40 million, among other things for that and for incomplete access answers (Arts. 7, 12, 13, 15, 17, 26) `[read]` [summary](https://www.edpb.europa.eu/system/files/2023-08/fr_external_summary_final_decision_art_60.pdf) |
| Telling the recipients | 19 | The company passes the deletion on, and names the recipients if asked `[repo]` |
| Storage on the device | ePrivacy Art. 5(3) | Reading an ID or sending off a hashed email from the browser needs consent in principle; the EDPB counts both as access to the device (Guidelines 2/2023, paras. 61 to 63) `[read]` [PDF](https://www.edpb.europa.eu/system/files/2024-10/edpb_guidelines_202302_technical_scope_art_53_eprivacydirective_v2_en_0.pdf) |

### United Kingdom

- UK GDPR Arts. 11, 12(2), 15, 17, 19 and 21 follow the same structure `[memory]`; for Arts. 12 and 15 see [gdpr-request-requirements.md](gdpr-request-requirements.md), section 7. I found no sign that the Data (Use and Access) Act 2025 changed the definition of personal data or Art. 11 `[search]`, but the Act and the consolidated text could not be opened.
- The regulator (ICO) expects a company that relies on Art. 11 to *show* that it cannot identify the person, case by case, and not to use it as a shortcut `[search]` [ICO](https://ico.org.uk/for-organisations/uk-gdpr-guidance-and-resources/artificial-intelligence/building-trust-and-transparency-into-generative-ai-development-our-work-to-create-regulatory-certainty/data-protection-challenges-and-our-expectations) (written about AI models).
- The ICO treats targeted online advertising as direct marketing, so the absolute objection applies `[search]` [ICO on O'Carroll v Meta](https://ico.org.uk/about-the-ico/media-centre/news-and-blogs/2025/03/statement-on-ocarroll-vs-meta/).
- Its guidance on cookies and similar technologies was finalised on 29 April 2026 `[search]` [ICO](https://ico.org.uk/about-the-ico/media-centre/news-and-blogs/2026/04/final-storage-and-access-technologies-guidance-published/).
- EDPB guidelines and newer EU judgments do not bind in the UK.

### Real cases with a cookie ID or an advertising ID

| Case | What happened | Outcome |
|---|---|---|
| **Criteo**, France, two complaints from 2018 | Identifier is personal data; access answers incomplete; "deletion" did not delete | Fine EUR 40 million, 15 June 2023 `[read]`; upheld 2026 `[search]` |
| **Xandr** (Microsoft), noyb, Italy, July 2024 | The person attached his cookie value; Xandr said it could not identify him. Its own figures for 2022: 1,294 access requests, none granted | Italian authority is investigating (last entry February 2025) `[search]` [noyb](https://noyb.eu/node/1442), [case page](https://noyb.eu/fr/project/online-advertising/c084) |
| **noyb series on cookies as proof**, from February 2023 (PubMatic, Krux and others) | Companies asked for other proof or did not answer | Receipt confirmed; no decision found `[search]` [project page](https://noyb.eu/en/project/identification-authentication/c060-03) |
| **Google advertising ID**, noyb, Austria, May 2020 | Google said it could not verify a person without an account from the advertising ID alone | No decision found `[search]` [The Register](https://www.theregister.com/2020/05/13/google_android_gdpr_complaint/) |
| **Meta Business Tools**, German higher courts, 2025 and 2026 | Users with an account asked for data collected on other sites; several courts ordered full answers and deletion | Several judgments, no Federal Court ruling found `[search]` [OLG Hamm, 8 U 21/25](https://nrwe.justiz.nrw.de/olgs/hamm/j2026/8_U_21_25_Urteil_20260309.html) |

**In plain words:** the guidance is clearly on the person's side, one big decision supports it, and the complaints that test precisely "I gave you my cookie ID and you refused" have been waiting for years.

## 5. What works in practice

### How companies take such requests

| Company | Way in | What it wants |
|---|---|---|
| **Adsquare** | Form on its privacy page, or email | Only the advertising ID and an email address for the answer. It asks people *not* to add telephone number or home address `[search]` [Adsquare](https://adsquare.com/privacy). The best example found |
| **Cuebiq** | Web form for opt-out, access and deletion | Advertising ID `[search]` [Cuebiq](https://cuebiq.com/privacy-request/) |
| **Azira** | Web form, or email for opt-outs | No account needed `[search]` [Azira](https://www.azira.com/privacy-policy) |
| **Mobilewalla** | Form, or email for EU residents | "We cannot process your request without a valid MAID" (advertising ID) `[delistd]`, [GDPR notice](https://www.mobilewalla.com/gdpr-privacy-notice-2023) `[search]` |
| **Ogury** | Web page | Advertising ID, for opt-out or deletion `[search]` [Ogury](https://consent.ogury.co/) |
| **Zeotap** | Browser page for cookies, an app for advertising IDs | Cannot search without one of them; a hashed email finds only data stored under that hash `[delistd]` |
| **Magnite**, **PubMatic**, **OpenX**, **Index Exchange** | Own web pages | A device or cookie ID. PubMatic answered that it does "not recognize" names or email addresses `[delistd]` |
| **LiveRamp** | Portal per country, or country mailbox | Works with email, name, address, telephone number, so a normal request fits `[search]` [LiveRamp UK](https://liveramp.com/uk/privacy/your-rights), `[delistd]` |
| **InMobi** | Email | A signed statement ("affidavit") with full name, advertising IDs and confirmation of a cookie `[search]` [InMobi form](https://go.inmobi.net/hubfs/InMobi%20-%20Subject%20Access%20Request%20-%20Affidavit%20.pdf) |
| **Kochava** | Form | Full name, postal address and advertising ID `[delistd]` |
| **Irys** | Reply to an email | Advertising ID and proof of address such as a utility bill, compared with its location data `[delistd]` |
| **Adform** | Own page | A scan of an ID document `[delistd]` |

**How often does it work?** A German research team asked 38 advertising companies with cookie IDs after the GDPR began: 21 (55%) answered within the time limit and 13 (34%) sent a copy of the data. In a second round about a fifth gave access and about a third said they held nothing under that ID `[search]` [study, 2019](https://link.springer.com/chapter/10.1007/978-3-030-31500-9_5). Nothing newer of this kind was found.

### Warning: a request can create the link that did not exist

- **What can happen.** A location broker holds a trail under a number. A letter from `firstname.lastname@...`, signed with the full name and naming that number, tells the broker whose trail it is. The same goes for an ad company and a browsing history.
- **The protection is only legal.** The company may use the information strictly for the request (EDPB 01/2022, para. 65). It still has the email in its mailbox, and brokers do lose data: Gravy Analytics was hacked in January 2025 `[search]`.
- **It concerns Unlist directly.** Unlist's letters carry the Subject's name and leave from the Subject's own address. They are the wrong vehicle for an advertising ID `[analysis]`.

**Advice for the person, in this order** `[analysis]`:

1. Ask yourself whether the request is worth it. Deleting the ID on the phone stops the flow without telling anybody anything.
2. If you want the old data gone, write down the ID (Android: Settings > Privacy > Ads) or take a screenshot *before* you delete it.
3. Use the company's own page on the same phone or in the same browser. It reads the ID there and usually needs no name.
4. Delete the advertising ID or clear the cookies after that. If you ask by email, you can delete first and ask with the old ID: the link then points to a number that collects nothing new.
5. If an email is needed, use a fresh address that does not contain your name, and do not sign with your name. The law does not require a name for a request by identifier; the identifier is what identifies you.
6. Never send a list of places, your home address, or a utility bill to a location broker.
7. If the company insists on a name, a signed statement or an ID document, stop and decide anew. Asking for more than necessary is against paras. 65 to 68 of the guidelines, and a complaint to the authority is possible.

## 6. What is better than a request

Ordered by effect for the effort. Steps 1 to 4 take about ten minutes together and need no company's cooperation.

| # | Step | What it achieves | Limits |
|---|---|---|---|
| 1 | **Delete the advertising ID** (Android: Settings > Privacy > Ads > Delete advertising ID) or **forbid tracking** (iPhone: Settings > Privacy & Security > Tracking, switch off "Allow Apps to Request to Track") | New records can no longer be joined through this ID; apps get zeros `[read]` Google, Apple. This is the key of the data sets in section 2 | Other keys remain (IP address, login, fingerprint). Google lets apps fall back to another identifier under conditions `[read]`. On iPhone also switch off apps that were allowed earlier: Apple documents that they keep access if their own permission stays on `[read]` |
| 2 | **Take away location permission** from apps that do not need it, else "only while using" and "approximate" | Nothing exact to sell. The CNIL recommends "only while the app is used" and checking the permissions regularly `[read]` [public page](https://www.cnil.fr/fr/geolocalisation-applications-mobiles-proteger-vos-donnees) | The IP address still shows the region |
| 3 | **Remove apps** that live from advertising, or use free-software or paid ones | Ends the code that sends data | Effort, habits |
| 4 | **A browser that blocks third-party cookies**, plus an ad blocker | Stops most cookie matching and auctions in the browser | Does not help inside apps |
| 5 | **Refuse in consent banners**, including "legitimate interest" | The refusal is passed on to all participants in the TCF. Since version 2.2 personalised ads may not rest on legitimate interest `[read]` specification | Must be repeated per site and device. Compliance varies: one study estimated that 65% of sites probably collected data despite a refusal `[search]` [TechRadar on ETH Zurich](https://techradar.com/vpn/vpn-privacy-security/clicking-reject-all-cookies-might-not-be-as-effective-as-thought-report-finds-nearly-half-of-websites-still-just-loaded-tracking-services-anyway) |
| 6 | **Use different email addresses** (aliases) for shops and logins | Breaks IDs made from the email address | Needs a provider with aliases |
| 7 | **Central opt-out for email-based IDs:** UID2 at transparentadvertising.com, EUID at transparentadvertising.eu | One entry per email address or number reaches all participants `[read]` [UID2](https://github.com/IABTechLab/uid2docs/blob/main/docs/getting-started/gs-opt-out.md), `[search]` [EUID](https://euid.eu/docs/getting-started/gs-opt-out) | The address must be typed in there. An opt-out, not a deletion of old data |
| 8 | **Utiq consenthub** | Withdraws all Utiq consents at once `[search]` | Only for that system |
| 9 | **Television:** switch off viewing data and interest-based advertising | Ends much of the collection | Several switches; tests found traffic going on after opt-out `[search]` [summary](https://allaboutcookies.org/smart-tv-tracking-privacy-opt-out) |
| 10 | **Registers in the real world** (below) | Cuts a main source of the address trade, lasts for years | Country by country |
| 11 | **Global Privacy Control** (a browser signal: "do not sell or share") | One switch. Harmless | **No settled effect in Europe**, see below |
| 12 | **Industry opt-out pages** (youronlinechoices.eu, YourAdChoices, AppChoices) | Some companies stop personalised ads | Weak: it works through a cookie, so clearing cookies undoes it. In a test of the US page, the most successful browser still got a failure for 21 of 129 companies `[search]` [The Markup](https://themarkup.org/privacy/2021/03/25/i-tried-to-use-the-ad-tech-industrys-tool-to-opt-out-of-personalized-ads-did-it-work). It hides ads rather than ending collection |

### Global Privacy Control in the EU and the UK

- The specification's own legal guide says European regulators *may* come to treat the signal as a withdrawal (Art. 7) and an objection (Art. 21), and "to date, no European regulator has explicitly made this case" `[read]` [guide, section 5.2](https://github.com/w3c/gpc/blob/main/explainer.md).
- The nearest court ruling concerns the older "Do Not Track" signal: the Berlin Regional Court held against LinkedIn that an objection can be made by such an automated signal (24 August 2023, 16 O 420/19, not final when reported) `[search]` [vzbv](https://www.vzbv.de/urteile/gericht-untersagt-datenschutzverstoesse-von-linkedin).
- The Commission proposed binding browser signals (Art. 88b of the Digital Omnibus). The EDPB and EDPS "strongly welcome" it (Joint Opinion 2/2026, para. 108) `[read]`. The Council removed it from its position in 2026 `[search]` [noyb](https://noyb.eu/en/eu-member-states-and-google-suddenly-want-keep-cookie-banners).
- UK: no ICO position found `[search]`.

### Registers in the real world

| Country | Step | What it does |
|---|---|---|
| Germany | Objection at the residents' registration office: § 50(5) Bundesmeldegesetz (BMG) against passing data to parties before elections, for anniversaries and to address-book publishers; § 42(3) BMG for people whose spouse, parent or child belongs to a church and who do not belong to it themselves | Free, lasts. `[search]` [§ 50](https://www.gesetze-im-internet.de/bmg/__50.html), [§ 42](https://www.gesetze-im-internet.de/bmg/__42.html) |
| Germany | § 44(3) BMG: simple register information for advertising or address trading needs the person's consent | Nothing to do, except never to give that consent `[search]` [§ 44](https://www.gesetze-im-internet.de/bmg/__44.html) |
| Germany | § 51 BMG, block on information | Only for people in danger (threats, stalking). Two years, renewable `[search]` |
| Germany | Robinson lists (advertising mail, telephone, email) | Voluntary; only companies that compare their lists honour it `[memory]` |
| Austria | Robinson list of the Economic Chamber (§ 151(9) Gewerbeordnung): address publishers and direct-marketing companies must use it. ECG list (§ 7 E-Commerce Act) against advertising email | `[search]` [WKO](https://www.wko.at/robinsonliste), [RTR](https://www.rtr.at/TKP/service/ecg-liste/ecg-list.en.html) |
| UK | Opt out of the **open register**; the full register cannot be left | Strong: closes a main legal source of address data `[search]` [gov.uk](https://www.gov.uk/electoral-register/opt-out-of-the-open-register) |
| UK | Telephone Preference Service (live marketing calls); Mailing Preference Service (addressed post) | TPS is the official register `[search]`; MPS is an industry scheme |

### California's DROP, and nothing like it in the EU

- Since January 2026 a Californian can tell all registered data brokers (more than 500) at once to delete. Since 1 August 2026 the brokers must fetch the requests at least every 45 days. Besides name, date of birth, postcode, email and telephone number, people may add a **mobile advertising ID, a connected-TV ID and a vehicle number** to be found better `[search]` [CalPrivacy: how DROP works](https://privacy.ca.gov/drop/how-drop-works), [data brokers](https://cppa.ca.gov/data_brokers). It is for Californian residents only.
- I found no EU or UK plan for a broker register or a central deletion request. The proposed Digital Fairness Act (11 November 2026, COM(2026) 1100) would limit some profiling for advertising; summaries mention nothing about data brokers `[search]` [summary](https://www.scl.org/digital-fairness-act-eu-proposes-biggest-overhaul-of-consumer-law-in-two-decades/).
- DROP shows what the law in Europe lacks: a duty to register and one door for all. It also shows that an authority, not a private tool, is the right place to collect name and device ID together `[analysis]`.

## 7. Organizations in this trade for the EU and UK list

**31 of the 39 below are in Unlist's list already.** The bundled list has 3,086 records, 352 of them in the category `ads`; only 17 of those 352 are marked as Broker, and no record says by what the company recognises people `[read]`. What is missing is mostly that fact, not the contact.

How to read: *Knows people by* is the key that works in a request. "**in**" = record exists in Unlist's bundled list under that slug; "**new**" = not in the list. Contacts tagged `[D]` come from that record, others are tagged by source. Where that column has no tag it rests on what Delistd noted from the company's policy or answer `[delistd]`, or on the company pages named in section 5 `[search]`. **No contact here was checked on the company's own page in this session.** Confirm before the first request.

### Location data and app advertising

| Organization, country | Kind | Knows people by | Privacy contact and source | List |
|---|---|---|---|---|
| adsquare GmbH, DE | location audiences | advertising ID | privacy@adsquare.com `[D]`, also on its [privacy page](https://adsquare.com/privacy) `[search]` | in: `adsquare` |
| Datarade GmbH, DE | marketplace for data sets | does not hold the sets, by its own account | privacy@datarade.ai `[D]` | in: `datarade` (category "credit agency" looks wrong) |
| Eskimi, LT (legal form not verified) | ad buying platform, named in the Databroker Files; denies the claim | cookie, advertising ID, location | dpo@eskimi.com `[delistd]`, [policy](https://www.eskimi.com/privacy-policy) | new |
| Redmob LLC (country not found) | location broker, named in the Databroker Files | advertising ID | privacy@redmob.io `[delistd]` | new |
| Datasys Group Inc, US (formerly Datastream Group) | data broker, source of the first samples; says it stopped location trade `[search]` | advertising ID, email | privacy@datasys.com `[delistd]` | new |
| Gravy Analytics Inc / Unacast, US | location broker | advertising ID | privacy@gravyanalytics.com `[D]`; now privacy@unacast.com `[delistd]` | in: `gravyanalytics` (contact probably outdated) |
| Venntel Inc, US | location data for authorities, subsidiary of Gravy | advertising ID, IP address | privacy@venntel.com `[D]` | in: `venntel` |
| Azira LLC, US | location analytics | advertising ID | privacy@azira.com and form `[search]` [policy](https://www.azira.com/privacy-policy) | new |
| Cuebiq, US | location analytics | advertising ID | privacy@cuebiq.com, form `[D]` | in: `cuebiq` |
| Foursquare Labs Inc, US | location data and audiences | advertising ID; account email | privacy@foursquare.com `[D]` | in: `foursquare` |
| Mobilewalla Inc, US | consumer data from apps and auctions | advertising ID | privacy@mobilewalla.com `[search]` [GDPR notice](https://www.mobilewalla.com/gdpr-privacy-notice-2023) | new |
| Ogury Ltd, GB/FR (seat not verified) | app and web advertising | advertising ID | dpo@ogury.co `[search]` [notice](https://privacy.ogury.com/) | new |
| InMobi Pte Ltd, SG (London office in the record) | app advertising | advertising ID, cookie | dsr@inmobi.com `[D]` | in: `inmobi` |

### Advertising platforms and auctions

| Organization, country | Kind | Knows people by | Privacy contact and source | List |
|---|---|---|---|---|
| Criteo SA, FR | advertising that follows shoppers | cookie, advertising ID, hashed email | dpo@criteo.com `[D]`; fined by the CNIL `[read]` | in: `criteo` |
| The UK Trade Desk Ltd, GB | ad buying platform; joint controller of EUID `[read]` | cookie, advertising ID, EUID (email) | dpo@thetradedesk.com, form `[D]` | in: `thetradedesk` |
| Microsoft (Xandr, formerly AppNexus), US/IE | ad marketplace | cookie (`uuid2`), advertising ID | not found; the record is old. Policy: [Xandr](https://about.ads.microsoft.com/solutions/xandr/platform-privacy-policy) `[search]` | in: `appnexus` (outdated) |
| Magnite Inc, US (formerly Rubicon Project) | auction house | cookie, advertising ID | privacy@magnite.com, dpo@magnite.com `[search]` [cookie policy](https://www.magnite.com/legal/platform-cookie-policy/) | in: `rubiconproject` (outdated) |
| PubMatic, US/NL | auction house | cookie, advertising ID | privacy@pubmatic.com `[D]` | in: `pubmatic` |
| Index Exchange Inc, CA | auction house | cookie, device ID | gdpr@legalarmy.net (outside privacy office) `[D]`; privacy@indexexchange.com `[delistd]` | in: `indexexchange` |
| OpenX, US/PL | auction house | cookie, device ID | privacy@openx.com `[D]` | in: `openx` |
| Smart AdServer SAS (Equativ), FR | auction house | cookie, advertising ID `[analysis]` | privacy@smartadserver.com `[D]` | in: `smartadserver` |
| Adform A/S, DK | ad buying and audience platform | cookie, advertising ID, IP address | dpo@adform.com, form `[D]` | in: `adform` |
| Taboola Inc, US | ads under articles | cookie, hashed email in some cases | privacy@taboola.com `[D]` | in: `taboola` |
| Outbrain / Teads, GB/FR/US | ads under articles and in video | cookie | ob-privacy@tead.com (Outbrain); dpo@teads.com and a form (Teads) `[D]` | in: `outbrain`, `teads` |
| Quantcast International Ltd, IE | audience measurement and sales | cookie, device ID | privacy.qil@quantcast.com, form `[D]` | in: `quantcast` |

### ID companies and audience data

| Organization, country | Kind | Knows people by | Privacy contact and source | List |
|---|---|---|---|---|
| ID5 Technology Ltd, GB | universal ID | own ID, hashed email, advertising ID `[search]` | privacy@id5.io `[D]` | in: `id5` |
| LiveRamp (one company per country: GB, FR, DE, NL and others) | ID graph joining offline and online data | **email, name, address, telephone number**, cookie, advertising ID | ukprivacy@, privacy.de@, cil@ (FR) liveramp.com `[D]` | in: `liveramp-gb`, `-de`, `-fr`, `-nl`; GB, FR and NL covered in [eu-uk-brokers.md](eu-uk-brokers.md) |
| Utiq SA/NV, BE | ID with telephone companies | internet connection after consent | privacy@utiq.com `[D]`; rights through consenthub `[search]` | in: `utiq` |
| European netID Foundation, DE | login ID of media companies | login email | not found | new |
| zeotap GmbH, DE | audience data, ID graph | advertising ID, cookie, hashed email or telephone number | privacy@zeotap.com, form `[D]` | in: `zeotap` |
| Roq.ad GmbH, DE | joins devices of one person | cookie, advertising ID, IP address `[analysis]` | privacy@roq.ad `[D]` | in: `roq-ad` |
| emetriq GmbH, DE (Telekom) | audience data | cookie, advertising ID | datenschutz@telekom.de `[D]`; datenschutz@emetriq.com `[delistd]`. The two disagree | in: `emetriq` |
| Semasio GmbH, DE | audience data | cookie only, by its own answer `[delistd]` | privacy@semasio.com `[D]` | in: `semasio` |
| Weborama, FR | audience data | cookie | privacy@weborama.com `[D]` | in: `weborama`, Broker |
| Sirdata, FR | audience data | cookie, hashed email | dpo@sirdata.fr, form `[delistd]` | new |
| Epsilon International UK Ltd, GB/US (took over Lotame) | audience data, offline data | email, name, cookie `[memory]` | privacy@epsilon.com `[D]`; Lotame merged into it on 1 October 2025 `[delistd]` | in: `epsilon-com`; `lotame` is outdated |
| NextRoll Ltd, IE | advertising that follows shoppers | cookie; hashed email `[memory]` | dpo@nextroll.com `[D]` | in: `nextroll`, Broker |
| Samba TV (Free Stream Media Corp), US | television viewing data | TV ID, IP address `[memory]` | privacy@samba.tv `[D]`; insists on its form `[delistd]` | in: `samba-tv` |
| Alphonso Inc (LG Ad Solutions), US | television viewing data | TV ID, current IP address | infoEU@alphonso.tv `[D]`; compliance@lgads.tv and a form `[delistd]` | in: `alphonso-tv` |

**Companies that know people by name** (Acxiom, Experian, AZ Direct, Deutsche Post Direkt, Österreichische Post, CRIF, SCHUFA, 192.com and others) are in [eu-uk-brokers.md](eu-uk-brokers.md) and mostly in the list already. For a request by letter they matter most.

**Google and Meta** sell access, not data sets, and have their own account tools. They are in the list and not repeated here.

**The industry's own register**, the TCF Global Vendor List, could not be opened. It names the vendors and links their privacy pages, but gives no email address `[read]` in the specification. It would be the right source to complete this table.

### Checked on the companies' own pages (added 2027-01-01, after this research)

Pages opened in a browser. "By" is what the company needs to find a record when somebody asks, not everything it stores.

| Company | By | What its page says | Contact |
|---|---|---|---|
| [Adsquare](https://adsquare.com/privacy) | advertising ID | "we only require your Mobile Advertising ID and an email address to communicate with you" | privacy@adsquare.com |
| [Azira](https://www.azira.com/privacy-policy) | advertising ID | requests without an advertising ID found nothing and were asked to send it | privacy@azira.com |
| [Mobilewalla](https://www.mobilewalla.com/global-opt-out-request) | advertising ID | "we cannot process your request without a valid MAID". It also gets hashed email addresses | privacy@mobilewalla.com |
| [Unacast](https://www.unacast.com/request-your-information) (Gravy Analytics, Inc.) | advertising ID | "do not send your name, phone number, or any other personal information". It also gets hashed email addresses, IP addresses and TV identifiers | privacy@unacast.com |
| [Venntel](https://www.venntel.com/privacy-policy) | advertising ID | the same wording as Unacast | privacy@venntel.com |
| [Cuebiq](https://cuebiq.com/privacy-request/) | advertising ID | must check "ownership of the mobile advertising ID" | privacy@cuebiq.com |
| [Eskimi](https://www.eskimi.com/privacy-policy) | advertising ID, cookie | both are its "User ID" | dpo@eskimi.com |
| [Ogury](https://privacy.ogury.com/) | advertising ID | rights through its User Choice Portal (not opened). It also gets hashed email addresses | dpo@ogury.co |
| [Semasio](https://www.semasio.com/legal/privacy-policies) | cookie | "we cannot act on your request if you do not use this privacy center or supply us with an active cookie ID" | privacy@semasio.com |
| [OpenX](https://www.openx.com/legal/ad-exchange-privacy-policy/) | device ID, cookie | requests "require your device ID because OpenX does not collect directly identifying information like your name or email address" | dpo@openx.com |
| [Magnite](https://www.magnite.com/legal/user-choice-portal/) (was Rubicon Project) | cookie, advertising ID | needs "your Digital Identifiers", such as a screenshot of them | privacy@magnite.com |
| [Index Exchange](https://www.indexexchange.com/privacy/rights-exercising-rights/) | cookie, advertising ID | a form that works in the browser concerned; otherwise an email with the advertising ID | privacy@indexexchange.com |
| [Taboola](https://policies.taboola.com/privacy-policy/) | cookie, advertising ID | "we do not know or process your name, email address, or other identifiable data" | privacy@taboola.com, dpo@taboola.com |
| [Outbrain](https://www.outbrain.com/privacy/de/) | cookie, advertising ID | does not process name, email address or postal address | ob-privacy@teads.com |
| [Criteo](https://www.criteo.com/privacy/your-rights/) | cookie, advertising ID, hashed email | rights by email | dpo@criteo.com |
| [NextRoll](https://www.nextroll.com/privacy) | cookie, hashed email | hashes of addresses typed on its customers' sites | dpo@nextroll.com |
| [emetriq](https://www.emetriq.com/datenschutz/) | cookie, advertising ID | an ID stored in the browser | datenschutz@emetriq.com |

Contacts read on their own pages without more about how they recognise people: Adform, Alphonso, Epsilon, Foursquare, ID5, InMobi, Quantcast, Samba TV, Teads, Utiq, Weborama.

**A company may hold hashed email addresses and still be marked as knowing only devices here**, when it says that it finds records by the device. A letter would give it the plain address that belongs to the hash, and with it a name for the location trail.

**German Brokers that are written to:** the contact was read on the own page of ABIS, Acxiom, adpublisher, AZ Direct, Capaneo, Creditreform, CRIF, CS Connect, eGENTIC, EURO-PRO, Intrum, Kaspr, MIS, Nexiga, Österreichische Post, panadress, QUADRESS, Regis24 and SCHUFA. ABIS answers only with name and postal address; CRIF also asks for proof of identity. `www.bisnode.de` leads to Dun & Bradstreet.

**Still not confirmed**, because the page refused automated reading, showed nothing or did not answer: Das Telefonbuch, Deutsche Post Adress, Deutsche Post Direkt, Dun & Bradstreet, IHD, infoscore (Experian), LiveRamp, Locatefamily, PubMatic, Sales.Rocks, Xandr and zeotap; The Trade Desk's page names no email address. Brokers for other countries were not looked at.

## 8. What it means for Unlist

### How Unlist stands today `[read]` in this repository

- **Letters are already strong.** The Access Request asks for named recipients (with C-154/21), for the source, for all data and for a copy. The Removal Request objects to direct marketing, withdraws consent, and asks the Organization to tell recipients and to name them (Art. 19). What is missing: a word that the search should include identifiers made from the email address, and a question for the identifiers themselves.
- **Discovery sees only senders of mail.** None of the location or auction companies above ever writes to the person.
- **Ad-tech companies in the list would get a useless letter.** If one is opened by hand, the person's name and email go to a company that holds neither.
- **An advertising ID can already be sent.** The details reply offers stored details of the kind "Other". There is no warning about the link it creates.

### Proposals, in order

**1. Mark what an Organization recognises people by, and do not write where a name cannot match. Do first.**
- *Gives:* no pointless letters, and no name given to a company that had none. For those Organizations Unlist shows their own page and the advice from section 5, and hands the step to the Subject, as it already does for web forms.
- *Costs:* one optional field in the list format (for example `recognises-by`), values for about 30 records, one notice in both languages. The facts need confirming on the companies' pages.
- *Fits:* rule 7, because it removes requests. Nothing is contacted.

**2. Follow the chain from an answer. Do first.**
- *Gives:* when an Organization names a source or recipient, the Operator can pick it, or add it as a new Organization, and open a Case that says "named by X on this date". This reaches brokers that never wrote an email, with evidence instead of guesswork.
- *Costs:* a field "who was named" when an answer is recorded, matching against the list, a note on the new Case. No automatic reading needed. Ticket-sized.
- *Why the core loop is incomplete without it:* the loop says "discover Organizations", and our letters already ask for these names. Today the answer leads nowhere.
- *Risk:* answers may list dozens of advertising partners. Offer them, never open Cases in bulk; proposal 1 keeps the useless ones out.

**3. Two sentences in the letters. Do first, after a legal check.**
- *Access Request:* "Please also search for data stored under identifiers derived from my email address, such as a hash of it, and tell me the identifiers under which you store data about me." *Removal Request:* the same search, and deletion of those identifiers.
- *Costs:* a few lines in two languages, an entry in `letters/LEGAL-CHECK.md` (EDPB 01/2022, paras. 45 and 69; not for the UK text). No new data leaves, because the letter names the email address anyway and is sent from it.
- *Do not* threaten, and do not quote Art. 11 in the first letter.

**4. One plain guide page, "Stop the collection at its source". Do first.**
- *Gives:* steps 1 to 10 of section 6, the warning of section 5, and a short text without a name that a person can copy and send themselves. For most people this does more than any letter.
- *Costs:* text in two languages, to be checked once a year because menus change. Plain page inside the app; links open only when clicked.
- *Fits:* no reminder, no checklist with progress, no score.

**5. "Brokers that matter" for people without mail from them. Next, needs the human's decision.**
- *Gives:* a start for people whose mailbox shows no Broker: a short list per country of address traders, credit agencies, people search and email-based ID companies, each with one line on what it holds.
- *Costs:* little code; the list has 66 records marked as Broker. Picking about ten per country needs care.
- *Risk:* there is no sign that these companies hold anything, and the request tells them name and email. So: a short list, one at a time, never "ask all", and only Organizations that work by name or email.
- *Why the core loop is incomplete without it:* mail is a poor detector for exactly the companies whose business is not to be noticed.

**6. Warning on the details reply when the Organization asks for a device identifier. Later.**
- *Gives:* if a company answers "send us your advertising ID", the Operator sees the risk and the safer way (their form, a neutral address) before choosing. The value is typed into that one reply and not kept as a stored detail.
- *Costs:* a notice and one text field. The sent letter would still hold the ID as evidence; the person must know that.

### Not at all

- **Storing advertising IDs, cookie values, IP addresses or location as a detail of a Subject.** It would put name and device number side by side in our database, which is what this trade tries to buy.
- **Reading identifiers from phones or browsers** (an app, an extension). A new component, and a tracker by another name.
- **Writing to the whole advertising industry** or to every company of the vendor list. Hundreds of letters, almost no matches, names spread for nothing.
- **Checking leaked or traded data sets** for a Subject.
- **Calculating and sending hashes.** The letter is sent from the plain address, so a code hides nothing.
- **Fetching the vendor list automatically.** It would contact a third party, and it has no contacts.
- **Filling in opt-out forms** for the person.

### Decisions for the human

1. **Should Unlist ever send a device identifier in a Subject's name?** *Recommendation:* no automatic use and no storage. Explain the safer way, and allow it only as a deliberate answer after a warning (proposal 6).
2. **May Unlist suggest Brokers for which there is no sign that they hold data?** This widens the scope from "what your mail shows" and tells a name to companies that may not know it. *Recommendation:* yes, as a small opt-in list with one approval per letter (proposal 5).

Everything else above can be decided by the agent.

## Could not verify

- **The talk.** media.ccc.de could not be opened; no transcript was found. I neither heard nor read it.
- **All netzpolitik.org and BR articles** are known only from search summaries. Numbers and names should be checked there before they are published anywhere.
- **EUR-Lex** gave an empty page to this session, **curia.europa.eu** and **ico.org.uk** could not be read, and **legislation.gov.uk** was down for maintenance. Judgments are quoted only as far as EDPB documents quote them. The wording of Recitals 26 and 30 and of Art. 21(5) is from memory. For the UK no statute or guidance was read.
- **German statutes and authority reports** (BMG, Berlin, Hamburg, North Rhine-Westphalia) come from search summaries.
- **No company page was opened.** Every contact and every statement on what a company demands is second-hand. Delistd's notes are dated and careful, but they are a project's notes, and US answers may differ from answers to Europeans.
- **Legal entities and seats** of Eskimi, Redmob, Ogury, Azira, Magnite, Index Exchange and Microsoft's Xandr business are not confirmed.
- **TCF Global Vendor List**: content, size and terms unread.
- **Outcome** of the noyb complaints, the Irish inquiry into Quantcast (opened 2019), the Austrian case on Google's advertising ID, and the LinkedIn appeal: none found, which does not mean none exist.
- **Lifetimes** of single cookies and of the ID5, netID and TV identifiers.
- **Loyalty programmes in the UK** (Nectar, Tesco) and car makers' practice were not researched.
- **Whether step 4 in section 5** (delete first, ask with the old ID) is accepted by each company. Some want a screenshot of the current ID.

## Main sources read

- EDPB Guidelines 01/2022 on the right of access, v2.1; 01/2025 on pseudonymisation (consultation version); 02/2026 on anonymisation (consultation version, 7 July 2026); 2/2023 on Art. 5(3) ePrivacy, v2.0; EDPB-EDPS Joint Opinion 2/2026. Links in the text.
- EDPB summary of the final decision on Criteo, EDPBI:FR:OSS:D:2023:809, and the [digest of decisions on access](https://www.edpb.europa.eu/system/files/2025-01/oss-case-digest-right-of-access_en.pdf), which cites it.
- CNIL: two pages on location and apps (July 2026), opinion 2020-137, recommendation on vehicle location (June 2026).
- IAB Tech Lab: [OpenRTB 2.6](https://github.com/InteractiveAdvertisingBureau/openrtb2.x) (commit `21109db`), TCF string and vendor list format (commit `703fc29`), [UID2 documentation](https://github.com/IABTechLab/uid2docs) (commit `c989645`); [EUID documentation](https://github.com/European-Unified-ID/EUID-docs) (commit `37eba83`); W3C [Global Privacy Control](https://github.com/w3c/gpc) (commit `d2703e2`).
- Google Play help on the advertising ID; Apple developer documentation on `advertisingIdentifier`.
- `datenanfragen/data` and Delistd's `data/brokers.yaml`, at the commits named above. Delistd was used for facts about companies; nothing was copied into Unlist's list.
