require "json"
require "open3"

def api(*args)
  body, status = Open3.capture2("gh", "api", "--paginate", "--slurp", *args)
  abort "::error::Failed to retrieve signed build metadata" unless status.success?

  JSON.parse(body)
rescue JSON::ParserError
  abort "::error::Malformed signed build JSON"
end

def entries(pages, key)
  raise "Malformed #{key} pages" unless pages.is_a?(Array) && !pages.empty?

  pages.flat_map do |page|
    list = page[key] if page.is_a?(Hash)
    raise "Malformed #{key} page" unless list.is_a?(Array) && list.all?(Hash)

    list
  end
end

def select_build(pages, sha, branch, repo)
  candidates = entries(pages, "workflow_runs").select do |entry|
    unless entry.values_at("head_sha", "head_branch", "path", "status", "conclusion", "event")
                .all? { |field| field.is_a?(String) && !field.empty? } &&
           entry["head_repository"].is_a?(Hash) && entry["head_repository"]["full_name"].is_a?(String)
      raise "Malformed workflow run metadata"
    end
    entry["head_sha"] == sha && entry["head_branch"] == branch &&
      entry["head_repository"]["full_name"] == repo &&
      entry["path"] == ".github/workflows/build-artifacts.yml" &&
      entry["status"] == "completed" && entry["conclusion"] == "success" &&
      %w[push workflow_dispatch].include?(entry["event"])
  end
  # Workflow run numbers increase on new runs, not on reruns. Only the
  # newest successful run's latest attempt may supply the signed artifact.
  run = candidates.max_by do |entry|
    unless entry.values_at("run_number", "id", "run_attempt").all? { |id| id.is_a?(Integer) && id.positive? }
      raise "Malformed workflow run number, ID or attempt"
    end
    entry.values_at("run_number", "run_attempt")
  end
  raise "No successful default-branch signed build for this commit. Wait for CI and rerun." unless run

  [run["id"], "tiny-switcher-macos-arm64-#{sha}-#{run['run_attempt']}"]
end

def verify_artifact(pages, name)
  artifacts = entries(pages, "artifacts")
  unless artifacts.all? { |artifact| artifact["name"].is_a?(String) && [true, false].include?(artifact["expired"]) }
    raise "Malformed signed artifact metadata"
  end

  matches = artifacts.select { |artifact| artifact["name"] == name }
  reason = if matches.empty?
             "missing"
           elsif matches.size > 1
             "ambiguous"
           elsif matches.first["expired"]
             "expired"
           else
             return
           end
  raise "Signed artifact #{name} is #{reason} for the newest successful run. No replacement build will be started."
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
