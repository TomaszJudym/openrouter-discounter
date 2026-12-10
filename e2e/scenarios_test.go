package e2e

// The suite proves the two explicit provider values the repo emits end to
// end: cmd/pipresets writes models.json/settings.json from live stub prices,
// and every overridden agent names one fully-qualified model — openrouter
// with an @preset/<slug> id, or darkbloom with the real Darkbloom model id.
// Scenario A prices Darkbloom below OpenRouter, so every agent picks
// Darkbloom (and must carry the role prompt client-side); B prices it above,
// so every agent picks OpenRouter (and must carry no prompt, the preset
// applies it). Neither side falls back to the other, and both providers stay
// populated in models.json on both days.
//
// The headless pi check is opt-in: set E2E_PI=1 (and have pi plus
// pi-subagents installed) to run one real pi turn through the emitted
// settings. It covers the OpenRouter route only: the Darkbloom route's stub
// serves no completions. Without E2E_PI every Go-side assertion still runs.

import (
	"os"
	"slices"
	"strings"
	"testing"
)

const (
	openrouterProvider = "openrouter"
	darkbloomProvider  = "darkbloom"
	openrouterBase     = "https://openrouter.ai/api/v1"
	darkbloomBase      = "https://api.darkbloom.dev/v1"
)

// agents are the pi-subagents builtins piconfig writes a model override for.
var agents = []string{"worker", "oracle", "reviewer", "researcher", "evidence-auditor", "delegate", "scout"}

// removedProxy is the deleted loopback proxy's name, assembled so the string
// stays out of the tree: the repo carries zero mentions of it.
var removedProxy = "db" + "proxy"

func TestDarkbloomCheaperSurfaceIsSelected(t *testing.T) {
	t.Parallel()
	s := newScenario(t, orExpensive, dbDirect)
	s.runPipresets()
	checkProviders(t, s)
	checkOverrides(t, s, darkbloomProvider)
	checkPrompts(t, s, true)
}

func TestCheaperOpenRouterSurfaceIsSelected(t *testing.T) {
	t.Parallel()
	s := newScenario(t, orCheap, dbDirect)
	s.runPipresets()
	checkProviders(t, s)
	checkOverrides(t, s, openrouterProvider)
	checkPrompts(t, s, false)

	t.Run("pi", func(t *testing.T) {
		if os.Getenv("E2E_PI") != "1" {
			t.Skip("set E2E_PI=1 to run the headless pi routing check")
		}
		s.patchForPi(openrouterProvider)
		events := s.runPi(delegateMarker + ": ask the oracle subagent to reply with one word.")
		if !subagentRan(events) {
			t.Fatalf("pi did not run the oracle subagent: %v", events)
		}
		if answer := subagentResult(events); !strings.Contains(answer, "hello from "+presetOracle) {
			t.Errorf("oracle answered %q, want the OpenRouter stub's %s to have served it", answer, presetOracle)
		}
		if !assistantUsed(events, openrouterProvider, presetWorker) {
			t.Errorf("no parent turn from %s/%s; providers seen: %v", openrouterProvider, presetWorker, assistantProviders(events))
		}
		if calls := s.or.chatsSnapshot(); !hasModel(calls, presetOracle) {
			t.Errorf("OpenRouter stub saw %v, want a completion for %s", calls, presetOracle)
		}
	})
}

// checkProviders asserts both explicit providers at their production roots:
// openrouter lists the managed preset ids, darkbloom the real Darkbloom ids,
// never an @preset id; both carry the $NAME key interpolation.
func checkProviders(t *testing.T, s *scenario) {
	t.Helper()
	or := s.providerModelIDs(openrouterProvider)
	for _, want := range []string{presetWorker, presetOracle} {
		if !slices.Contains(or, want) {
			t.Errorf("openrouter models = %v, want %s", or, want)
		}
	}
	db := s.providerModelIDs(darkbloomProvider)
	if !slices.Contains(db, dbModelID) {
		t.Errorf("darkbloom models = %v, want the real id %s", db, dbModelID)
	}
	for _, id := range db {
		if strings.HasPrefix(id, "@preset/") {
			t.Errorf("darkbloom carries the preset id %q: Darkbloom has no presets", id)
		}
	}
	for provider, want := range map[string]struct{ baseURL, apiKey string }{
		openrouterProvider: {openrouterBase, "$OPENROUTER_API_KEY"},
		darkbloomProvider:  {darkbloomBase, "$DARKBLOOM_API_KEY"},
	} {
		prov := s.provider(provider)
		if got := prov["baseUrl"]; got != want.baseURL {
			t.Errorf("%s baseUrl = %v, want %s", provider, got, want.baseURL)
		}
		if got := prov["apiKey"]; got != want.apiKey {
			t.Errorf("%s apiKey = %v, want the %s interpolation", provider, got, want.apiKey)
		}
	}
	for _, name := range []string{"models.json", "settings.json"} {
		if strings.Contains(s.configText(name), removedProxy) {
			t.Errorf("%s still names the removed proxy", name)
		}
	}
}

// checkOverrides asserts every agent override is exactly one fully-qualified
// model on the wanted side: no bare id and no provider pair.
func checkOverrides(t *testing.T, s *scenario, side string) {
	t.Helper()
	for _, agent := range agents {
		got := s.agentOverride(agent)
		switch side {
		case openrouterProvider:
			if want := openrouterProvider + "/" + presetSlug(agent); got != want {
				t.Errorf("agentOverrides.%s.model = %q, want %q", agent, got, want)
			}
		case darkbloomProvider:
			if want := darkbloomProvider + "/" + dbModelID; got != want {
				t.Errorf("agentOverrides.%s.model = %q, want %q", agent, got, want)
			}
			if strings.Contains(got, "@preset/") {
				t.Errorf("agentOverrides.%s.model = %q carries a preset id on Darkbloom", agent, got)
			}
		}
		if !strings.HasPrefix(got, openrouterProvider+"/") && !strings.HasPrefix(got, darkbloomProvider+"/") {
			t.Errorf("agentOverrides.%s.model = %q names no explicit provider", agent, got)
		}
	}
}

// checkPrompts asserts the role prompt rides in the agent override exactly
// when the slot routes to Darkbloom: there the client sends it, while the
// OpenRouter preset applies it server-side.
func checkPrompts(t *testing.T, s *scenario, want bool) {
	t.Helper()
	for _, agent := range agents {
		got, has := s.agentOverrideEntry(agent)["systemPrompt"].(string)
		if has != want {
			t.Errorf("agentOverrides.%s systemPrompt present = %v, want %v", agent, has, want)
			continue
		}
		if want && got == "" {
			t.Errorf("agentOverrides.%s systemPrompt is empty", agent)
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
