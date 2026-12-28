require "minitest/autorun"
require_relative "select-artifact"

class SignedArtifactTest < Minitest::Test
  def setup
    @run = {
      "id" => 32, "run_number" => 13, "run_attempt" => 2, "head_sha" => "abc", "head_branch" => "master",
      "head_repository" => { "full_name" => "owner/app" },
      "path" => ".github/workflows/build-artifacts.yml", "status" => "completed",
      "conclusion" => "success", "event" => "push"
    }
    @name = "tiny-switcher-macos-arm64-abc-2"
  end

  def choose(*runs)
    select_build(runs.map { |run| { "workflow_runs" => [run] } }, "abc", "master", "owner/app")
  end

  def test_only_successful_default_branch_builds_for_the_exact_commit_qualify
    ineligible = {
      "head_sha" => "def", "head_branch" => "feature", "head_repository" => { "full_name" => "fork/app" },
      "path" => ".github/workflows/check.yml", "event" => "pull_request",
      "status" => "in_progress", "conclusion" => "failure"
    }.map { |key, value| @run.merge(key => value) }
    assert_raises(RuntimeError) { choose(*ineligible) }
    assert_equal [32, @name], choose(*ineligible, @run)
    assert_equal [32, @name], choose(@run.merge("event" => "workflow_dispatch"))
  end

  def test_newest_successful_run_wins_across_pages_even_if_an_older_run_was_rerun
    older = @run.merge("run_number" => 12, "id" => 31, "run_attempt" => 4)
    previous = @run.merge("run_attempt" => 1)
    failed = @run.merge("run_number" => 14, "id" => 33, "conclusion" => "failure")
    assert_equal [32, @name], choose(older, previous, @run, failed)
    assert_equal [32, @name], choose(failed, @run, previous, older)
  end

  def test_malformed_later_pages_are_not_ignored
    [nil, {}, { "workflow_runs" => [nil] }, { "workflow_runs" => {} }].each do |page|
      assert_raises(RuntimeError) do
        select_build([{ "workflow_runs" => [@run] }, page], "abc", "master", "owner/app")
      end
    end
    [[], {}, [nil], [{ "artifacts" => false }]].each do |pages|
      assert_match(/Malformed/, assert_raises(RuntimeError) { verify_artifact(pages, @name) }.message)
    end
  end

  def test_invalid_run_metadata_does_not_fall_back_to_an_older_build
    assert_raises(RuntimeError) { choose(@run.merge("run_attempt" => 0), @run) }
    assert_raises(RuntimeError) { choose(@run.merge("id" => "32"), @run) }
    assert_raises(RuntimeError) { choose(@run, @run.merge("run_number" => nil)) }
    assert_raises(RuntimeError) { choose(@run, {}) }
    assert_raises(RuntimeError) { choose(nil) }
  end

  def test_artifact_must_be_unique_unexpired_and_from_the_selected_attempt
    valid = { "name" => @name, "expired" => false }
    old = valid.merge("name" => "tiny-switcher-macos-arm64-abc-1")
    verify_artifact([{ "artifacts" => [old] }, { "artifacts" => [valid] }], @name)
    { "missing" => [old], "expired" => [old, valid.merge("expired" => true)],
      "ambiguous" => [valid, valid], "Malformed" => [valid.merge("expired" => "false")] }.each do |reason, records|
      pages = records.map { |record| { "artifacts" => [record] } }
      assert_includes assert_raises(RuntimeError) { verify_artifact(pages, @name) }.message, reason
    end
  end
end
