package main

import (
	"github.com/tomaszjudym/openrouter-discounter/internal/discounts"
	"github.com/tomaszjudym/openrouter-discounter/internal/pipeline"
	"github.com/tomaszjudym/openrouter-discounter/internal/preset"
	"github.com/tomaszjudym/openrouter-discounter/internal/rank"
)

// route is one preset slug's Darkbloom side: up to preset.TopN Darkbloom
// model ids in rank order, and whether they go before the OpenRouter
// preset.
type route struct {
	direct  []string
	dbFirst bool
}

// routes maps preset slugs to their Darkbloom side. A slug without a route
// goes to OpenRouter only.
type routes map[string]route

// buildRoutes takes each preset's Darkbloom picks by the rule the
// OpenRouter presets use (preset.Picks). Any slug with Darkbloom picks
// routes the Darkbloom-direct side first; OpenRouter is the fallback for
// those slugs and the only backend for slugs with no Darkbloom picks.
func buildRoutes(res pipeline.Result) routes {
	out := make(routes, len(res.Direct))
	for _, sr := range res.Direct {
		slug, ok := preset.Slugs[sr.Sector]
		if !ok {
			continue
		}
		picks := preset.Picks(sr.Rows)
		ids := directIDs(picks)
		if len(ids) == 0 {
			continue
		}
		out[slug] = route{direct: ids, dbFirst: true}
	}
	return out
}

func directIDs(rows []rank.Row) []string {
	ids := make([]string, 0, len(rows))
	for _, r := range rows {
		if id, ok := discounts.DirectID(r.Endpoint); ok {
			ids = append(ids, id)
		}
	}
	return ids
}
