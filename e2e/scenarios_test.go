package e2e

// The suite proves the two explicit provider values the repo emits end to
// end: cmd/pipresets writes models.json/settings.json from live stub prices,
// and every overridden agent names one provider — openrouter with an
// @preset/<slug> id, or Darkbloom with a real model id. Scenario A prices
// Darkbloom below OpenRouter, so every agent picks the Darkbloom surface;
// B prices it above, so every agent picks OpenRouter. Neither side falls back
// to the other.
//
// The headless pi check is opt-in: set E2E_PI=1 (and have pi plus
// pi-subagents installed) to run one real pi turn through the emitted
// settings. It covers the OpenRouter surface only: the Darkbloom surface needs
// a client-side prompt and a Darkbloom base URL that piconfig does not emit
// yet. Without E2E_PI every Go-side assertion still runs.

import (
	"os"
	"slices"
	"strings"
	"testing"
)

func TestDarkbloomCheaperSurfaceIsSelected(t *testing.T) {
	t.Parallel()
	s := newScenario(t, orExpensive, dbDirect)
	s.runPipresets()
	// The direct row undercuts OpenRouter on every sector, so the emit has to
	// put each agent on the Darkbloom surface. That surface's emitted provider
	// name is the one listing the managed ids.
	surface := s.directSurface()
	if surface == "openrouter" {
		t.Fatalf("directSurface = openrouter, want the Darkbloom provider")
	}
	checkSurfaces(t, s, func(string) string { return surface })
}

func TestCheaperOpenRouterSurfaceIsSelected(t *testing.T) {
	t.Parallel()
	s := newScenario(t, orCheap, dbDirect)
	s.runPipresets()
	// With OpenRouter cheaper, the direct row is not a discount. The Direct
	// side still carries rows for byCost roles, but piconfig points every
	// affected agent to the cheaper OpenRouter surface.
	checkSurfaces(t, s, func(string) string { return "openrouter" })

	t.Run("pi", func(t *testing.T) {
		if os.Getenv("E2E_PI") != "1" {
			t.Skip("set E2E_PI=1 to run the headless pi routing check")
		}
		s.patchForPi("openrouter")
		events := s.runPi(delegateMarker + ": ask the oracle subagent to reply with one word.")
		if !subagentRan(events) {
			t.Fatalf("pi did not run the oracle subagent: %v", events)
		}
		if answer := subagentResult(events); !strings.Contains(answer, "hello from "+presetOracle) {
			t.Errorf("oracle answered %q, want the OpenRouter stub's %s to have served it", answer, presetOracle)
		}
		if !assistantUsed(events, "openrouter", presetWorker) {
			t.Errorf("no parent turn from openrouter/%s; providers seen: %v", presetWorker, assistantProviders(events))
		}
		if calls := s.or.chatsSnapshot(); !hasModel(calls, presetOracle) {
			t.Errorf("OpenRouter stub saw %v, want a completion for %s", calls, presetOracle)
		}
	})
}

// checkSurfaces asserts the emitted config for a run: the openrouter provider
// carries the managed ids at the documented production root, and every
// overridden agent points at the surface `want` names for it.
func checkSurfaces(t *testing.T, s *scenario, want func(agent string) string) {
	t.Helper()
	if ids := s.providerModelIDs("openrouter"); !slices.Contains(ids, presetOracle) || !slices.Contains(ids, presetWorker) {
		t.Errorf("openrouter models = %v, want %s and %s", ids, presetOracle, presetWorker)
	}
	if got := s.provider("openrouter")["baseUrl"]; got != "https://openrouter.ai/api/v1" {
		t.Errorf("openrouter baseUrl = %v, want the production root", got)
	}
	for _, agent := range []string{"worker", "oracle", "reviewer", "researcher", "evidence-auditor", "delegate", "scout"} {
		if got, want := s.agentOverride(agent), want(agent)+"/"+presetSlug(agent); got != want {
			t.Errorf("agentOverrides.%s.model = %q, want %q", agent, got, want)
		}
	}
}

// presetSlug maps a pi-subagents agent to its managed preset slug, mirroring
// internal/piconfig's agentFor table.
func presetSlug(agent string) string {
	slug := map[string]string{
		"worker":           presetWorker,
		"oracle":           presetOracle,
		"reviewer":         "@preset/admech-code-reviewer",
		"researcher":       "@preset/admech-code-researcher",
		"evidence-auditor": "@preset/admech-code-auditor",
		"delegate":         "@preset/admech-code-delegate",
		"scout":            "@preset/admech-code-scout",
	}[agent]
	if slug == "" {
		panic("unknown agent " + agent)
	}
	return slug
}

func hasModel(calls []chatCall, model string) bool {
	return slices.ContainsFunc(calls, func(c chatCall) bool { return c.Model == model })
}

// subagentResult is the text the oracle tool returned to the parent: the
// child's answer, carried back through OpenRouter.
func subagentResult(events []piEvent) string {
	for _, ev := range events {
		if ev.Type != "tool_execution_end" || ev.ToolName != "subagent" || ev.IsError {
			continue
		}
		for _, c := range ev.Result.Content {
			return c.Text
		}
	}
	return ""
}

func subagentRan(events []piEvent) bool {
	for _, ev := range events {
		if ev.Type == "tool_execution_end" && ev.ToolName == "subagent" && !ev.IsError {
			return true
		}
	}
	return false
}

func assistantUsed(events []piEvent, provider, model string) bool {
	for _, ev := range events {
		if ev.Type != "message_end" || ev.Message.Role != "assistant" {
			continue
		}
		if ev.Message.Provider == provider && ev.Message.Model == model {
			return true
		}
	}
	return false
}

func assistantProviders(events []piEvent) []string {
	seen := make([]string, 0, 4)
	for _, ev := range events {
		if ev.Type != "message_end" || ev.Message.Role != "assistant" {
			continue
		}
		seen = append(seen, ev.Message.Provider+"/"+ev.Message.Model)
	}
	return seen
}
