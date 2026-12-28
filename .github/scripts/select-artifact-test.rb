require "minitest/autorun"
require_relative "select-artifact"

class SignedArtifactTest < Minitest::Test
  def setup
    @run = {
      "id" => 32, "run_attempt" => 2, "head_sha" => "abc", "head_branch" => "master",
      "head_repository" => { "full_name" => "owner/app" },
      "path" => ".github/workflows/build-artifacts.yml", "status" => "completed",
      "conclusion" => "success", "event" => "push"
    }
    @name = "tiny-switcher-macos-arm64-abc-2"
  end

  def choose(*runs)
    select_build({ "workflow_runs" => runs }, "abc", "master", "owner/app")
  end

  def test_only_successful_default_branch_builds_for_the_exact_commit_qualify
    ineligible = {
      "head_sha" => "def", "head_branch" => "feature", "head_repository" => { "full_name" => "fork/app" },
      "path" => ".github/workflows/check.yml", "event" => "pull_request",
      "status" => "in_progress", "conclusion" => "failure"
    }.map { |key, value| @run.merge(key => value) }
    assert_raises(RuntimeError) { choose(*ineligible) }
    assert_equal [32, @name], choose(*ineligible, @run, @run.merge("id" => 31))
    assert_equal [32, @name], choose(@run.merge("event" => "workflow_dispatch"))
  end

  def test_invalid_run_metadata_does_not_fall_back_to_an_older_build
    assert_raises(RuntimeError) { choose(@run.merge("run_attempt" => 0), @run) }
    assert_raises(RuntimeError) { choose(@run.merge("id" => "32"), @run) }
    assert_raises(RuntimeError) { choose(nil) }
  end

  def test_artifact_must_be_unique_unexpired_and_from_the_selected_attempt
    valid = { "name" => @name, "expired" => false }
    old = valid.merge("name" => "tiny-switcher-macos-arm64-abc-1")
    verify_artifact({ "artifacts" => [old, valid] }, @name)
    [[], [old], [valid, valid], [valid.merge("expired" => true)],
     [valid.merge("expired" => "false")], [nil]].each do |invalid|
      assert_raises(RuntimeError) { verify_artifact({ "artifacts" => invalid }, @name) }
    end
  end
end
