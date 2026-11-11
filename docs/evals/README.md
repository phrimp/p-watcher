# LLM evaluations

Reports of `observe-pipeline llm eval` (pipeline spec, "Golden-set comparison"): the
golden set through the live Claude API, scored against its labels, with cost and latency.
A report is kept here when it decides a configuration change (model, effort, prompt
version, confidence threshold).

    make pipeline CMD="llm eval"                     # the estimate only: nothing is called
    make pipeline CMD="llm eval --yes --report /app/reports/<date>-<model>-<prompt>.md"

Options: `--model`, `--effort`, `--prompt` (instead of llm.yaml's), `--sample N`,
`--only-checked` (items a person checked), `--concurrency N`. Private items (the local
corpus) count in the figures but appear by number only, so a report can be committed.
