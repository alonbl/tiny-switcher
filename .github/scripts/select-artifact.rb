require "json"
require "open3"

def api(*args)
  body, status = Open3.capture2("gh", "api", *args)
  abort "::error::Failed to retrieve signed build metadata" unless status.success?

  JSON.parse(body)
rescue JSON::ParserError
  abort "::error::Malformed signed build JSON"
end

def select_build(response, sha, branch, repo)
  runs = response["workflow_runs"] if response.is_a?(Hash)
  raise "Malformed workflow run list" unless runs.is_a?(Array) && runs.all?(Hash)

  run = runs.find do |entry|
    entry["head_sha"] == sha && entry["head_branch"] == branch &&
      entry["head_repository"].is_a?(Hash) && entry["head_repository"]["full_name"] == repo &&
      entry["path"] == ".github/workflows/build-artifacts.yml" &&
      entry["status"] == "completed" && entry["conclusion"] == "success" &&
      %w[push workflow_dispatch].include?(entry["event"])
  end
  raise "No successful default-branch signed build for this commit. Wait for CI and rerun." unless run
  unless [run["id"], run["run_attempt"]].all? { |id| id.is_a?(Integer) && id.positive? }
    raise "Malformed workflow run ID or attempt"
  end

  [run["id"], "tiny-switcher-macos-arm64-#{sha}-#{run['run_attempt']}"]
end

def verify_artifact(response, name)
  artifacts = response["artifacts"] if response.is_a?(Hash)
  raise "Malformed artifact list" unless artifacts.is_a?(Array) && artifacts.all?(Hash)

  matches = artifacts.select { |artifact| artifact["name"] == name }
  return if matches.size == 1 && matches.first["expired"] == false

  raise "Signed artifact missing, expired or ambiguous. No replacement build will be started."
end

if $PROGRAM_NAME == __FILE__
  sha = ARGV.fetch(0)
  branch = ENV.fetch("DEFAULT_BRANCH")
  repo = ENV.fetch("GH_REPO")
  runs = api("--method", "GET", "repos/#{repo}/actions/workflows/build-artifacts.yml/runs",
             "-f", "branch=#{branch}", "-f", "head_sha=#{sha}", "-f", "status=success", "-f", "per_page=100")
  begin
    run_id, name = select_build(runs, sha, branch, repo)
    verify_artifact(api("repos/#{repo}/actions/runs/#{run_id}/artifacts?per_page=100"), name)
  rescue RuntimeError => error
    abort "::error::#{error.message}"
  end
  puts "run_id=#{run_id}", "artifact=#{name}"
end
