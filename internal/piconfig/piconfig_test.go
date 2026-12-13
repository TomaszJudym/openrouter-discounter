package piconfig

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/tomaszjudym/openrouter-discounter/internal/pipeline"
	"github.com/tomaszjudym/openrouter-discounter/internal/preset"
	"github.com/tomaszjudym/openrouter-discounter/internal/rank"
)

// managedSectors are the rank sectors behind preset.ManagedSlugs, in slug
// order: the code and long-context workers first, then the seven
// admech-code roles.
var managedSectors = []string{
	"code",
	"long-context-reasoning",
	"admech-code-oracle",
	"admech-code-reviewer",
	"admech-code-researcher",
	"admech-code-auditor",
	"admech-code-delegate",
	"admech-code-scout",
	"admech-code-vision",
}

// sector builds one ranked sector with a single winner row served by an
// OpenRouter endpoint.
func sector(name string, price float64) rank.SectorResult {
	return rank.SectorResult{
		Sector: rank.Sector(name),
		Rows:   []rank.Row{{ModelID: "vendor/model-" + name, Endpoint: "prov/tag", Price: price, Was: price * 2, Pct: -50, Scored: true}},
	}
}

// darkID is the real Darkbloom model id the direct side serves for sector.
func darkID(sectorName string) string {
	return "orion-" + strings.TrimPrefix(sectorName, "admech-code-")
}

// directSector is sector's Darkbloom-direct row: the direct endpoint tag
// carries the real Darkbloom model id, as discounts.Direct builds it.
func directSector(name string, price float64) rank.SectorResult {
	return rank.SectorResult{
		Sector: rank.Sector(name),
		Rows:   []rank.Row{{ModelID: "vendor/model-" + name, Endpoint: "db:" + darkID(name), Price: price, Was: price * 2, Pct: -50, Scored: true}},
	}
}

// fixture is a pipeline.Result with an OpenRouter code row at orPrice and,
// when dbPrice is set, a Darkbloom-direct code row at dbPrice. The code
// sector is the admech-code preset on both sides (preset.Slugs).
func fixture(orPrice, dbPrice float64) pipeline.Result {
	res := pipeline.Result{OpenRouter: []rank.SectorResult{sector("code", orPrice)}}
	if dbPrice >= 0 {
		res.Direct = []rank.SectorResult{directSector("code", dbPrice)}
	}
	return res
}

// fullFixture is fixture for every managed sector, so both providers carry
// one entry per slot.
func fullFixture(orPrice, dbPrice float64) pipeline.Result {
	var res pipeline.Result
	for _, name := range managedSectors {
		res.OpenRouter = append(res.OpenRouter, sector(name, orPrice))
		res.Direct = append(res.Direct, directSector(name, dbPrice))
	}
	return res
}

// writeJSON writes path with content, 0600.
func writeJSON(t *testing.T, path, content string) {
	t.Helper()
	if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
		t.Fatal(err)
	}
}

func readConfig(t *testing.T, path string) map[string]any {
	t.Helper()
	raw, err := os.ReadFile(path) //nolint:gosec // G304: t.TempDir paths built by the test itself
	if err != nil {
		t.Fatal(err)
	}
	var obj map[string]any
	if err := json.Unmarshal(raw, &obj); err != nil {
		t.Fatal(err)
	}
	return obj
}

// modelIDs lists a provider's models.json entry ids.
func modelIDs(t *testing.T, obj map[string]any, provider string) []string {
	t.Helper()
	prov, ok := obj["providers"].(map[string]any)[provider].(map[string]any)
	if !ok {
		return nil
	}
	models, _ := prov["models"].([]any)
	out := make([]string, 0, len(models))
	for _, m := range models {
		if em, ok := m.(map[string]any); ok {
			if id, _ := em["id"].(string); id != "" {
				out = append(out, id)
			}
		}
	}
	return out
}

// overrideEntry is settings.json's subagents.agentOverrides[agent].
func overrideEntry(t *testing.T, dir, agent string) map[string]any {
	t.Helper()
	settings := readConfig(t, filepath.Join(dir, settingsFile))
	overrides, _ := settings["subagents"].(map[string]any)["agentOverrides"].(map[string]any)
	entry, _ := overrides[agent].(map[string]any)
	return entry
}

// overrideModel is settings.json's subagents.agentOverrides[agent].model.
func overrideModel(t *testing.T, dir, agent string) string {
	t.Helper()
	entry := overrideEntry(t, dir, agent)
	model, _ := entry["model"].(string)
	return model
}

// TestMergePreservesUserKeys checks that one Emit leaves every pre-existing
// user key — unrelated providers, models.json entries, settings keys and the
// thinking levels inside override entries — exactly as it found them.
func TestMergePreservesUserKeys(t *testing.T) {
	dir := t.TempDir()
	writeJSON(t, filepath.Join(dir, modelsFile), `{
	  "providers": {
	    "openrouter": {
	      "baseUrl": "https://openrouter.ai/api/v1",
	      "apiKey": "$OPENROUTER_API_KEY",
	      "api": "openai-completions",
	      "models": [
	        {"id": "user/favourite", "contextWindow": 400000},
	        {"id": "@preset/admech-code", "contextWindow": 262144, "managedBy": "openrouter-discounter"}
	      ]
	    },
	    "local": {
	      "baseUrl": "http://127.0.0.1:11434/v1",
	      "models": [{"id": "user/local"}]
	    }
	  }
	}`)
	writeJSON(t, filepath.Join(dir, settingsFile), `{
	  "theme": "dark",
	  "packages": ["npm:pi-subagents"],
	  "subagents": {
	    "defaultModel": "openrouter/x",
	    "agentOverrides": {
	      "worker": {"model": "openrouter/old", "thinking": "high"},
	      "scout": {"model": "openrouter/y", "thinking": "low"}
	    }
	  }
	}`)

	if _, err := Emit(dir, fixture(0.4, -1)); err != nil {
		t.Fatal(err)
	}
	checkUserModels(t, dir)
	checkUserSettings(t, dir)
}

// checkUserModels asserts the pre-existing models.json keys survive an emit.
func checkUserModels(t *testing.T, dir string) {
	t.Helper()
	models := readConfig(t, filepath.Join(dir, modelsFile))
	if ids := modelIDs(t, models, openrouterProvider); len(ids) != 2 || ids[0] != "user/favourite" || ids[1] != "@preset/admech-code" {
		t.Fatalf("user model entry lost or reordered wrongly: %v", ids)
	}
	prov := models["providers"].(map[string]any)[openrouterProvider].(map[string]any)
	if got, _ := prov["apiKey"].(string); got != "$OPENROUTER_API_KEY" {
		t.Fatalf("openrouter apiKey clobbered: %q", got)
	}
	local := models["providers"].(map[string]any)["local"].(map[string]any)
	if got, _ := local["baseUrl"].(string); got != "http://127.0.0.1:11434/v1" {
		t.Fatalf("unmanaged provider clobbered: %v", local)
	}
	db := models["providers"].(map[string]any)[darkbloomProvider].(map[string]any)
	if got, _ := db["baseUrl"].(string); got != darkbloomBase {
		t.Fatalf("darkbloom provider not emitted with its base URL: %v", db)
	}
}

// checkUserSettings asserts the pre-existing settings.json keys survive.
func checkUserSettings(t *testing.T, dir string) {
	t.Helper()
	settings := readConfig(t, filepath.Join(dir, settingsFile))
	if got, _ := settings["theme"].(string); got != "dark" {
		t.Fatalf("theme key lost: %v", settings)
	}
	if pkgs := settings["packages"].([]any); len(pkgs) != 1 || pkgs[0] != "npm:pi-subagents" {
		t.Fatalf("packages key lost: %v", settings["packages"])
	}
	sub := settings["subagents"].(map[string]any)
	if got, _ := sub["defaultModel"].(string); got != "openrouter/@preset/admech-code" {
		t.Fatalf("subagents.defaultModel not repointed to the worker slot: %q", got)
	}
	if got, _ := sub["defaultProvider"].(string); got != openrouterProvider {
		t.Fatalf("subagents.defaultProvider = %q, want %q", got, openrouterProvider)
	}
	worker := sub["agentOverrides"].(map[string]any)["worker"].(map[string]any)
	if got, _ := worker["model"].(string); got != "openrouter/@preset/admech-code" {
		t.Fatalf("worker model not updated: %q", got)
	}
	if got, _ := worker["thinking"].(string); got != "high" {
		t.Fatalf("worker thinking clobbered: %q", got)
	}
	scout := sub["agentOverrides"].(map[string]any)["scout"].(map[string]any)
	if got, _ := scout["model"].(string); got != "openrouter/y" {
		t.Fatalf("unmanaged agent override clobbered: %q", got)
	}
}

// TestExplicitProviderChoice picks the cheaper top pinnable row, preferring
// OpenRouter on a tie, and still populates both providers' models.json.
func TestExplicitProviderChoice(t *testing.T) {
	for _, tc := range []struct {
		name             string
		orPrice, dbPrice float64
		wantProvider     string
		wantModel        string
		wantCost         float64
	}{
		{"db cheaper", 0.5, 0.3, darkbloomProvider, "darkbloom/orion-code", 0.3},
		{"tie", 0.5, 0.5, openrouterProvider, "openrouter/@preset/admech-code", 0.5},
		{"db dearer", 0.3, 0.5, openrouterProvider, "openrouter/@preset/admech-code", 0.3},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			if _, err := Emit(dir, fixture(tc.orPrice, tc.dbPrice)); err != nil {
				t.Fatal(err)
			}
			entry := overrideEntry(t, dir, "worker")
			if got, _ := entry["model"].(string); got != tc.wantModel {
				t.Fatalf("worker override = %q, want %q", got, tc.wantModel)
			}
			sub := readConfig(t, filepath.Join(dir, settingsFile))["subagents"].(map[string]any)
			if got, _ := sub["defaultModel"].(string); got != tc.wantModel {
				t.Fatalf("subagents.defaultModel = %q, want the worker slot", got)
			}
			if got, _ := sub["defaultProvider"].(string); got != tc.wantProvider {
				t.Fatalf("subagents.defaultProvider = %q, want %s", got, tc.wantProvider)
			}
			models := readConfig(t, filepath.Join(dir, modelsFile))
			// Both sides stay fully populated regardless of the choice.
			or := findEntry(t, models, openrouterProvider, "@preset/admech-code")
			if got := costInput(t, or); got != tc.orPrice {
				t.Fatalf("openrouter cost.input = %v, want the OpenRouter row's %v", got, tc.orPrice)
			}
			db := findEntry(t, models, darkbloomProvider, "orion-code")
			if got := costInput(t, db); got != tc.dbPrice {
				t.Fatalf("darkbloom cost.input = %v, want the direct row's %v", got, tc.dbPrice)
			}
		})
	}
}

// TestDarkbloomMaxTokensOnly checks the 65536 cap is darkbloom-side-only:
// the OpenRouter preset's own config governs its requests.
func TestDarkbloomMaxTokensOnly(t *testing.T) {
	dir := t.TempDir()
	if _, err := Emit(dir, fullFixture(0.4, 0.3)); err != nil {
		t.Fatal(err)
	}
	models := readConfig(t, filepath.Join(dir, modelsFile))
	for _, slug := range preset.ManagedSlugs() {
		if _, ok := findEntry(t, models, openrouterProvider, "@preset/"+slug)["maxTokens"]; ok {
			t.Fatalf("@preset/%s openrouter entry must not set maxTokens", slug)
		}
	}
	for _, name := range managedSectors {
		entry := findEntry(t, models, darkbloomProvider, darkID(name))
		if got, _ := entry["maxTokens"].(float64); got != maxOutputTokens {
			t.Fatalf("%s darkbloom maxTokens = %v, want %d", name, got, maxOutputTokens)
		}
	}
}

// TestSystemPromptOnlyOnDarkbloomRoute checks the role prompt rides in the
// agent override only where the client must send it: Darkbloom has no
// presets, so the OpenRouter route omits it and the preset applies it
// server-side.
func TestSystemPromptOnlyOnDarkbloomRoute(t *testing.T) {
	want, ok := rolePrompt("admech-code")
	if !ok || want == "" {
		t.Fatal("no role prompt for admech-code")
	}

	dbDir := t.TempDir()
	if _, err := Emit(dbDir, fixture(0.4, 0.3)); err != nil {
		t.Fatal(err)
	}
	if got, _ := overrideEntry(t, dbDir, "worker")["systemPrompt"].(string); got != want {
		t.Fatalf("darkbloom-routed worker systemPrompt = %q, want the slot's role prompt", got)
	}

	orDir := t.TempDir()
	if _, err := Emit(orDir, fixture(0.3, 0.4)); err != nil {
		t.Fatal(err)
	}
	if _, ok := overrideEntry(t, orDir, "worker")["systemPrompt"]; ok {
		t.Fatal("openrouter-routed worker must not carry systemPrompt: the preset applies it")
	}

	// Switching a slot from darkbloom back to openrouter drops the prompt
	// this package wrote for the darkbloom route.
	if _, err := Emit(orDir, fixture(0.4, 0.3)); err != nil {
		t.Fatal(err)
	}
	if _, err := Emit(orDir, fixture(0.3, 0.4)); err != nil {
		t.Fatal(err)
	}
	if _, ok := overrideEntry(t, orDir, "worker")["systemPrompt"]; ok {
		t.Fatal("stale darkbloom prompt kept after the slot moved to openrouter")
	}

	// A prompt the user wrote themselves is not ours to delete.
	userDir := t.TempDir()
	writeJSON(t, filepath.Join(userDir, settingsFile), `{"subagents":{"agentOverrides":{"worker":{"systemPrompt":"my own prompt"}}}}`)
	if _, err := Emit(userDir, fixture(0.3, 0.4)); err != nil {
		t.Fatal(err)
	}
	if got, _ := overrideEntry(t, userDir, "worker")["systemPrompt"].(string); got != "my own prompt" {
		t.Fatalf("user systemPrompt clobbered: %q", got)
	}
}

// TestUnscoredDirectRowLoses checks piconfig uses the same scored, pinnable
// rows as the preset route rather than a price-only sector row.
func TestUnscoredDirectRowLoses(t *testing.T) {
	dir := t.TempDir()
	direct := directSector("code", 0.1)
	direct.Rows[0].Scored = false
	res := pipeline.Result{
		OpenRouter: []rank.SectorResult{sector("code", 0.4)},
		Direct:     []rank.SectorResult{direct},
	}
	if _, err := Emit(dir, res); err != nil {
		t.Fatal(err)
	}
	if got, want := overrideModel(t, dir, "worker"), "openrouter/@preset/admech-code"; got != want {
		t.Fatalf("worker override = %q, want %q", got, want)
	}
	models := readConfig(t, filepath.Join(dir, modelsFile))
	if ids := modelIDs(t, models, darkbloomProvider); len(ids) != 0 {
		t.Fatalf("unscored direct row produced a darkbloom entry: %v", ids)
	}
}

// TestNoDarkbloomRowLoses checks openrouter wins when the direct side has no
// row for the sector (no key, failed fetch, sector absent), while the
// darkbloom provider block is still emitted.
func TestNoDarkbloomRowLoses(t *testing.T) {
	dir := t.TempDir()
	if _, err := Emit(dir, fixture(0.4, -1)); err != nil {
		t.Fatal(err)
	}
	if got, want := overrideModel(t, dir, "worker"), "openrouter/@preset/admech-code"; got != want {
		t.Fatalf("worker override = %q, want %q", got, want)
	}
	settings := readConfig(t, filepath.Join(dir, settingsFile))
	if got, _ := settings["subagents"].(map[string]any)["defaultProvider"].(string); got != openrouterProvider {
		t.Fatalf("subagents.defaultProvider = %q, want %s", got, openrouterProvider)
	}
	models := readConfig(t, filepath.Join(dir, modelsFile))
	if ids := modelIDs(t, models, darkbloomProvider); len(ids) != 0 {
		t.Fatalf("darkbloom entries without a direct pick: %v", ids)
	}
	if got, _ := models["providers"].(map[string]any)[darkbloomProvider].(map[string]any)["apiKey"].(string); got != darkbloomKeyEnv {
		t.Fatalf("darkbloom apiKey = %q, want the $NAME interpolation", got)
	}
}

// TestProvidersAlwaysEmitted checks models.json declares both explicit
// providers even on a run with no picks: baseUrl and the environment key
// interpolation are always there.
func TestProvidersAlwaysEmitted(t *testing.T) {
	dir := t.TempDir()
	if _, err := Emit(dir, pipeline.Result{}); err != nil {
		t.Fatal(err)
	}
	models := readConfig(t, filepath.Join(dir, modelsFile))
	providers, _ := models["providers"].(map[string]any)
	if len(providers) != 2 {
		t.Fatalf("providers = %v, want exactly openrouter and darkbloom", providers)
	}
	for provider, base := range map[string]string{
		openrouterProvider: openrouterBase,
		darkbloomProvider:  darkbloomBase,
	} {
		prov := providers[provider].(map[string]any)
		if got, _ := prov["baseUrl"].(string); got != base {
			t.Fatalf("%s baseUrl = %q, want %q", provider, got, base)
		}
		if got, _ := prov["apiKey"].(string); got == "" || !strings.HasPrefix(got, "$") {
			t.Fatalf("%s apiKey = %q, want the $NAME interpolation", provider, got)
		}
	}
}

// TestNoPricedRowSkipsSlug checks a slug with rows on neither side gets no
// entry and no override: no broken references, no invented costs.
func TestNoPricedRowSkipsSlug(t *testing.T) {
	dir := t.TempDir()
	// only the code sector has rows; the seven admech-code-* slugs have none
	res := pipeline.Result{OpenRouter: []rank.SectorResult{sector("code", 0.4)}}
	if _, err := Emit(dir, res); err != nil {
		t.Fatal(err)
	}
	models := readConfig(t, filepath.Join(dir, modelsFile))
	if ids := modelIDs(t, models, openrouterProvider); !contains(ids, "@preset/admech-code") {
		t.Fatalf("priced slug missing: %v", ids)
	}
	over := readConfig(t, filepath.Join(dir, settingsFile))["subagents"].(map[string]any)["agentOverrides"].(map[string]any)
	if _, ok := over["oracle"]; ok {
		t.Fatalf("override for a rowless slug emitted: %v", over["oracle"])
	}
	if got := overrideModel(t, dir, "worker"); got != "openrouter/@preset/admech-code" {
		t.Fatalf("worker override = %v", got)
	}
}

// TestNoRowsLeavesSubagentDefaults checks a run with no priced rows
// anywhere leaves subagents.defaultModel and .defaultProvider alone
// instead of pinning them to a side with no model behind it.
func TestNoRowsLeavesSubagentDefaults(t *testing.T) {
	dir := t.TempDir()
	writeJSON(t, filepath.Join(dir, settingsFile), `{"subagents":{"defaultModel":"darkbloom/gemma-4-26b"}}`)
	if _, err := Emit(dir, pipeline.Result{}); err != nil {
		t.Fatal(err)
	}
	settings := readConfig(t, filepath.Join(dir, settingsFile))
	sub := settings["subagents"].(map[string]any)
	if got, _ := sub["defaultModel"].(string); got != "darkbloom/gemma-4-26b" {
		t.Fatalf("subagents.defaultModel clobbered without a pick: %q", got)
	}
	if _, ok := sub["defaultProvider"]; ok {
		t.Fatalf("defaultProvider invented without a pick: %v", sub["defaultProvider"])
	}
}

// TestGeneratedEntryShape checks the managed marker, the oracle's larger
// context window, reasoning on the thinking roles, the real Darkbloom ids,
// and that no non-admech preset leaks into either file.
func TestGeneratedEntryShape(t *testing.T) {
	dir := t.TempDir()
	res := fullFixture(0.4, 0.3)
	// Non-managed presets are selected every run but must never be emitted.
	res.OpenRouter = append(res.OpenRouter, sector("expensive-long", 0.1), sector("hermes-delegate", 0.1), sector("strongest-discount-half-light", 0.1))
	if _, err := Emit(dir, res); err != nil {
		t.Fatal(err)
	}
	models := readConfig(t, filepath.Join(dir, modelsFile))
	checkShape(t, models)
	checkNoSecrets(t, dir)
	if ids := modelIDs(t, models, openrouterProvider); len(ids) != len(preset.ManagedSlugs()) {
		t.Fatalf("openrouter entries = %v, want exactly the managed slugs", ids)
	}
	if ids := modelIDs(t, models, darkbloomProvider); len(ids) != len(preset.ManagedSlugs()) {
		t.Fatalf("darkbloom entries = %v, want exactly the managed slots", ids)
	}
	over := readConfig(t, filepath.Join(dir, settingsFile))["subagents"].(map[string]any)["agentOverrides"].(map[string]any)
	if len(over) != len(agentFor) {
		t.Fatalf("agentOverrides = %v, want exactly the %d pi-subagents agents", over, len(agentFor))
	}
	for agent := range over {
		if _, ok := agentFor[agent]; !ok {
			t.Fatalf("override for a non-pi-subagents agent: %s", agent)
		}
	}
}

// checkShape asserts both providers' entry shapes.
func checkShape(t *testing.T, models map[string]any) {
	t.Helper()
	oracle := findEntry(t, models, openrouterProvider, "@preset/admech-code-oracle")
	if got, _ := oracle["contextWindow"].(float64); got != oracleContextWindow {
		t.Fatalf("oracle contextWindow = %v", got)
	}
	if got, _ := oracle["reasoning"].(bool); !got {
		t.Fatal("oracle entry missing reasoning: true")
	}
	worker := findEntry(t, models, openrouterProvider, "@preset/admech-code")
	if got, _ := worker["contextWindow"].(float64); got != defaultContextWindow {
		t.Fatalf("worker contextWindow = %v", got)
	}
	if _, ok := worker["reasoning"]; ok {
		t.Fatal("worker entry must not claim reasoning")
	}
	for _, slug := range preset.ManagedSlugs() {
		entry := findEntry(t, models, openrouterProvider, "@preset/"+slug)
		if got, _ := entry["managedBy"].(string); got != managedBy {
			t.Fatalf("@preset/%s entry missing managedBy marker: %v", slug, entry)
		}
		if strings.HasPrefix(entry["id"].(string), "db:") {
			t.Fatalf("@preset/%s openrouter id carries a direct tag", slug)
		}
	}
	dbOracle := findEntry(t, models, darkbloomProvider, darkID("admech-code-oracle"))
	if got, _ := dbOracle["contextWindow"].(float64); got != oracleContextWindow {
		t.Fatalf("darkbloom oracle contextWindow = %v", got)
	}
	if got, _ := dbOracle["reasoning"].(bool); !got {
		t.Fatal("darkbloom oracle entry missing reasoning: true")
	}
	for _, name := range managedSectors {
		entry := findEntry(t, models, darkbloomProvider, darkID(name))
		if got, _ := entry["managedBy"].(string); got != managedBy {
			t.Fatalf("%s darkbloom entry missing managedBy marker: %v", name, entry)
		}
		if id, _ := entry["id"].(string); strings.HasPrefix(id, presetPrefix) {
			t.Fatalf("darkbloom entry uses a preset id: %q", id)
		}
	}
}

// TestEachAgentNamesOneProvider checks every override names one
// fully-qualified model on one provider, with the preset id only on the
// OpenRouter side and the real id only on Darkbloom.
func TestEachAgentNamesOneProvider(t *testing.T) {
	dir := t.TempDir()
	if _, err := Emit(dir, fullFixture(0.4, 0.3)); err != nil {
		t.Fatal(err)
	}
	for agent, slug := range agentFor {
		got := overrideModel(t, dir, agent)
		switch {
		case strings.HasPrefix(got, darkbloomProvider+"/"):
			if want := darkbloomProvider + "/" + darkID(orSector[slug]); got != want {
				t.Fatalf("%s override = %q, want %q", agent, got, want)
			}
		case strings.HasPrefix(got, openrouterProvider+"/"):
			if want := openrouterProvider + "/" + presetPrefix + slug; got != want {
				t.Fatalf("%s override = %q, want %q", agent, got, want)
			}
		default:
			t.Fatalf("%s override %q names no explicit provider", agent, got)
		}
	}
}

// checkNoSecrets asserts neither written file carries a literal key value.
func checkNoSecrets(t *testing.T, dir string) {
	t.Helper()
	for _, name := range []string{modelsFile, settingsFile} {
		raw, err := os.ReadFile(filepath.Join(dir, name)) //nolint:gosec // G304: t.TempDir paths built by the test itself
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(raw), "sk-or-") || strings.Contains(string(raw), "db-") {
			t.Fatalf("%s carries a literal secret: %s", name, raw)
		}
	}
}

// TestUnpickedEntriesSurvive checks a managed entry today's picks did not
// regenerate survives, so an override left on yesterday's id still resolves.
func TestUnpickedEntriesSurvive(t *testing.T) {
	dir := t.TempDir()
	writeJSON(t, filepath.Join(dir, modelsFile), `{"providers":{
	  "openrouter":{"models":[{"id":"@preset/admech-code-oracle","managedBy":"openrouter-discounter","contextWindow":1050000}]},
	  "darkbloom":{"models":[{"id":"orion-old","managedBy":"openrouter-discounter","maxTokens":65536}]}
	}}`)
	if _, err := Emit(dir, fixture(0.4, -1)); err != nil {
		t.Fatal(err)
	}
	models := readConfig(t, filepath.Join(dir, modelsFile))
	if ids := modelIDs(t, models, openrouterProvider); !contains(ids, "@preset/admech-code-oracle") {
		t.Fatalf("stale openrouter entry dropped: %v", ids)
	}
	if ids := modelIDs(t, models, darkbloomProvider); !contains(ids, "orion-old") {
		t.Fatalf("stale darkbloom entry dropped: %v", ids)
	}
}

// TestUnchangedContentNoWrite checks a second run over an already-written
// dir rewrites nothing: Changed is empty and mtimes are untouched.
func TestUnchangedContentNoWrite(t *testing.T) {
	dir := t.TempDir()
	if _, err := Emit(dir, fixture(0.4, 0.3)); err != nil {
		t.Fatal(err)
	}
	before := mtimes(t, dir)
	out, err := Emit(dir, fixture(0.4, 0.3))
	if err != nil {
		t.Fatal(err)
	}
	if len(out.Changed) != 0 {
		t.Fatalf("unchanged content reported changed files: %v", out.Changed)
	}
	if got := mtimes(t, dir); !equalTimes(before, got) {
		t.Fatal("files were rewritten despite unchanged content")
	}
}

// TestAtomicWriteLeavesNoTempFiles checks Emit never leaves a temp file
// behind and the written files are owner-only (0600).
func TestAtomicWriteLeavesNoTempFiles(t *testing.T) {
	dir := t.TempDir()
	if _, err := Emit(dir, fixture(0.4, 0.3)); err != nil {
		t.Fatal(err)
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range entries {
		if strings.HasPrefix(e.Name(), ".pipresets-") {
			t.Fatalf("temp file left behind: %s", e.Name())
		}
	}
	for _, name := range []string{modelsFile, settingsFile} {
		fi, err := os.Stat(filepath.Join(dir, name))
		if err != nil {
			t.Fatal(err)
		}
		if fi.Mode().Perm() != 0o600 {
			t.Fatalf("%s mode = %v, want 0600", name, fi.Mode().Perm())
		}
	}
}

// TestDryRunWritesNothing checks --dry-run reports the files it would write
// without touching the directory.
func TestDryRunWritesNothing(t *testing.T) {
	dir := t.TempDir()
	out, err := DryRun(dir, fixture(0.4, 0.3))
	if err != nil {
		t.Fatal(err)
	}
	if !contains(out.Changed, modelsFile) || !contains(out.Changed, settingsFile) {
		t.Fatalf("dry-run should report both files as would-change: %v", out.Changed)
	}
	if _, err := os.Stat(filepath.Join(dir, modelsFile)); !os.IsNotExist(err) {
		t.Fatalf("dry-run wrote models.json: %v", err)
	}
	if _, err := os.Stat(filepath.Join(dir, settingsFile)); !os.IsNotExist(err) {
		t.Fatalf("dry-run wrote settings.json: %v", err)
	}
}

// TestDryRunCreatesNoDir checks a dry run against a missing agent dir is
// write-free: it reports both files as would-change and leaves the dir
// itself uncreated (the agent dir is created only when applying).
func TestDryRunCreatesNoDir(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "absent", "agent")
	out, err := DryRun(dir, fixture(0.4, 0.3))
	if err != nil {
		t.Fatal(err)
	}
	if !contains(out.Changed, modelsFile) || !contains(out.Changed, settingsFile) {
		t.Fatalf("dry-run should report both files as would-change: %v", out.Changed)
	}
	if _, err := os.Stat(dir); !os.IsNotExist(err) {
		t.Fatalf("dry-run created the agent dir: %v", err)
	}
}

// TestDryRunThenEmitMatches checks the dry-run projection is exact: the
// subsequent real emit changes exactly the files the dry-run named.
func TestDryRunThenEmitMatches(t *testing.T) {
	dir := t.TempDir()
	projected, err := DryRun(dir, fixture(0.4, 0.3))
	if err != nil {
		t.Fatal(err)
	}
	out, err := Emit(dir, fixture(0.4, 0.3))
	if err != nil {
		t.Fatal(err)
	}
	if strings.Join(projected.Changed, ",") != strings.Join(out.Changed, ",") {
		t.Fatalf("dry-run projected %v, emit changed %v", projected.Changed, out.Changed)
	}
}

// TestOverridesMatchesSettings checks Overrides() agrees with the
// settings.json the emit wrote.
func TestOverridesMatchesSettings(t *testing.T) {
	dir := t.TempDir()
	res := fixture(0.5, 0.3)
	if _, err := Emit(dir, res); err != nil {
		t.Fatal(err)
	}
	want := Overrides(res)
	settings := readConfig(t, filepath.Join(dir, settingsFile))
	over := settings["subagents"].(map[string]any)["agentOverrides"].(map[string]any)
	for agent, model := range want {
		if got := over[agent].(map[string]any)["model"]; got != model {
			t.Fatalf("%s: settings.json has %q, Overrides says %q", agent, got, model)
		}
	}
	if len(want) != 1 {
		t.Fatalf("fixture should select one agent, got %v", want)
	}
}

// findEntry is the entry with id under provider's models.
func findEntry(t *testing.T, obj map[string]any, provider, id string) map[string]any {
	t.Helper()
	if !contains(modelIDs(t, obj, provider), id) {
		t.Fatalf("%s has no entry %s", provider, id)
	}
	prov := obj["providers"].(map[string]any)[provider].(map[string]any)
	for _, m := range prov["models"].([]any) {
		if em, ok := m.(map[string]any); ok && em["id"] == id {
			return em
		}
	}
	t.Fatalf("%s has no entry %s", provider, id)
	return nil
}

// costInput is an entry's cost.input.
func costInput(t *testing.T, entry map[string]any) float64 {
	t.Helper()
	cost, _ := entry["cost"].(map[string]any)
	got, _ := cost["input"].(float64)
	return got
}

func contains(xs []string, x string) bool {
	return slices.Contains(xs, x)
}

func mtimes(t *testing.T, dir string) map[string]int64 {
	t.Helper()
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	out := map[string]int64{}
	for _, e := range entries {
		fi, err := e.Info()
		if err != nil {
			t.Fatal(err)
		}
		out[e.Name()] = fi.ModTime().UnixNano()
	}
	return out
}

func equalTimes(a, b map[string]int64) bool {
	if len(a) != len(b) {
		return false
	}
	for k, v := range a {
		if b[k] != v {
			return false
		}
	}
	return true
}
