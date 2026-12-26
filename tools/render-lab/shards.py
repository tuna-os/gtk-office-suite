"""Which single-feature fixtures a render-parity lab shard runs (#3121).

Round-robin per app, in listing order: there are no committed per-fixture
timings to balance by. Each app is split on its own, so --app does not change
a shard's contents. The real documents have their own split, by printed pages
(fetch_real_corpus.py)."""


def fixture_shard(manifest, index, count):
    """Shard `index` (from 1) of `count` of fixtures.py's manifest."""
    seen, mine = {}, []
    for fx in manifest:
        position = seen.get(fx["app"], 0)
        seen[fx["app"]] = position + 1
        if position % count == index - 1:
            mine.append(fx)
    return mine


def journey_shard(journeys, index, count):
    """The same for edit_journeys.JOURNEYS ((app, ...) tuples), dealt from the
    last shard back: an app's odd fixture out already went to the first."""
    seen, mine = {}, []
    for journey in journeys:
        position = seen.get(journey[0], 0)
        seen[journey[0]] = position + 1
        if count - position % count == index:
            mine.append(journey)
    return mine
