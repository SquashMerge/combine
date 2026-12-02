// Test fixture only: joins pull requests to Jira issues by the issue key in the PR title. It
// ships nowhere and is read by tests/done_criterion.rs.
export default async function load(ctx) {
  const prs = await ctx.cli.run("gh-prs", {});
  const issues = await ctx.cli.run("jira-issues", { project: ctx.params.project });
  const byKey = new Map(issues.map((issue) => [issue.key, issue]));
  return prs.map((pr) => {
    const found = /[A-Z][A-Z0-9_]*-[0-9]+/.exec(pr.title);
    const issue = found ? byKey.get(found[0]) : undefined;
    return {
      key: "pr-" + pr.number,
      cells: {
        pr: "#" + pr.number,
        title: pr.title,
        issue: issue ? issue.key : "",
        issue_state: issue ? issue.state : "",
      },
    };
  });
}
