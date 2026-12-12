# Curated guide schema (`content/topics/<id>.json`)

Each file defines one guide, rendered in this order:
1. `title` + `intro`
2. `choices` ("What's happening?"): 1-4 readings per situation
3. `limits`: warnings and stop/get-help thresholds from cited sources
4. `prepare`: pre-emergency readings
5. `learn`: full manuals, videos, and ZIM articles
6. `route`: ordered learning steps (when `mode` is `"learn"`)
7. Coverage gaps from `content/gaps.json`

Metadata (publisher, edition, year, kind, page count, duration, transcript) is resolved at runtime from `catalog.json`; never duplicate it here. Items absent from smaller packs are omitted automatically by `/api/topics`.

```json
{
  "id": "water",
  "mode": "now",
  "title": "Get safe drinking water",
  "short": "Treat, store and find water",
  "intro": "One or two plain sentences describing scope; no procedures.",
  "keywords": ["water", "boil", "bleach", "purify", "filter", "thirsty", "drinking"],
  "choices": [
    {
      "id": "unsafe",
      "label": "Tap water is off or might be unsafe",
      "hint": "Boil-water notice, earthquake, flood, broken main",
      "read": [
        {"doc": "<catalog id>", "page": 9,
         "label": "Short action headline",
         "note": "What is on that page, <= 30 words, descriptive not prescriptive."}
      ]
    }
  ],
  "limits": [
    {"text": "Faithful paraphrase of source warning/stop condition.", "doc": "<catalog id>", "page": 12}
  ],
  "prepare": [ {"doc": "...", "page": 21, "label": "...", "note": "..."} ],
  "learn":   [ {"doc": "...", "label": "...", "note": "..."},
               {"zim": "zim/<file>.zim/<Article_path>", "title": "Article title", "label": "...", "note": "..."} ],
  "route": [
    {"title": "Step 1: ...", "goal": "Plain-language goal",
     "read": [ {"doc": "...", "page": 3, "label": "...", "note": "..."} ]}
  ],
  "related": ["sanitation", "food"]
}
```

## Rules

- `mode`: `"now"` (urgent need) or `"learn"` (learning track).
- Every `doc` must be a real `catalog.json` ID (never `metadata-video-*`). Use `video-...` IDs for videos (prefer captioned/reputable publishers).
- `page` is the 1-based PDF file page (matching `lastbook read --pages`); omit for HTML, video, or whole-document links. Always verify by reading the page.
- `label`, `note` (<= 30 words), `intro`, and `hint` describe page contents for a stressed non-expert; never add steps, doses, quantities, or advice absent from the page.
- `limits` must trace to the cited page; paraphrase faithfully and keep direct quotes under 15 words.
- High-stakes domains (medical, chemical, electrical, gas): prefer current WHO, CDC, EPA, FEMA, Red Cross, Hesperian, MSF, USDA, or extension sources; flag dated (e.g., 1980s civil defense) or clinician-targeted material in `note`.
- Target counts: 1-4 readings per choice, 3-8 in `prepare`, 4-10 in `learn`.
- Cross-guide branch: replace `read` on a choice with `"goto": "<guide id>/<choice id>"`.
- Validate after edits with `PYTHONPATH=$(bin/test-deps) python3 tools/validate_topics.py --data <LastbookData> [--allow-absent]`.

# Coverage gaps (`content/gaps.json`)

Keyed by guide `id`, shown at the bottom of the guide. `missing` lists unfound topics; `disagree` lists conflicts across sources. Plain sentences only:

```json
{"water": {"missing": ["No current CDC or EPA page on disinfecting drinking water."],
           "disagree": ["Sources give different bleach drop counts."]}}
```
