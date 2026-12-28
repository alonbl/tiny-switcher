require "json"
require "minitest/autorun"
require "open3"
require "tmpdir"

class ReleaseOrderTest < Minitest::Test
  def check(candidate, pages, cask = nil)
    Dir.mkdir("build") unless Dir.exist?("build")
    Dir.mktmpdir("release-test-", "build") do |dir|
      files = ["#{dir}/published.json"]
      File.write(files.first, pages.is_a?(String) ? pages : JSON.generate(pages))
      if cask
        files << "#{dir}/previous.rb"
        File.write(files.last, cask)
      end

      output, status = Open3.capture2e(
        { "RELEASE_TAG" => candidate }, RbConfig.ruby,
        File.join(__dir__, "check-release.rb"), *files
      )
      assert_equal output.empty? ? 0 : 1, status.exitstatus, output
      output
    end
  end

  def stable(tag)
    { tag_name: tag, draft: false, prerelease: false }
  end

  def test_first_release_and_ignored_nonstable_versions
    assert_empty check("v1.0.0-1", [])
    draft = stable("draft").merge(draft: true)
    preview = stable("preview").merge(prerelease: true)
    assert_empty check("v1.0.0-1", [[draft, preview]])
  end

  def test_numeric_order_across_pages
    pages = [[stable("v1.9.9-100")], [stable("v1.10.0-9")]]
    assert_empty check("v1.10.0-10", pages)
    assert_match(/must be newer.*v1.10.0-9/, check("v1.10.0-9", pages))
    assert_match(/must be newer.*v1.10.0-9/, check("v1.10.0-8", pages))
  end

  def test_current_cask_can_be_ahead_of_releases
    cask = "  version \"2.0.0,12\"\n"
    assert_empty check("v2.0.1-1", [], cask)
    assert_match(/must be newer.*v2.0.0-12/, check("v2.0.0-11", [], cask))
    assert_match(/Cannot determine/, check("v3.0.0-1", [], cask * 2))
    assert_match(/Cannot determine/, check("v3.0.0-1", [], cask + "version :latest"))
    assert_match(/Cannot determine/, check("v3.0.0-1", [], "version :latest"))
  end

  def test_unparseable_tags_fail_closed
    assert_match(/Cannot compare/, check("bad", []))
    assert_match(/Cannot compare/, check("v01.0.0-1", []))
    assert_match(/Cannot compare/, check("v1.0.0-1", [[stable("bad")]]))
  end

  def test_malformed_metadata_cannot_skip_a_published_release
    candidate = "v1.0.0-1"
    assert_match(/Malformed release JSON/, check(candidate, "[["))
    assert_match(/paginated release data/, check(candidate, [stable("v2.0.0-1")]))
    release = stable("v2.0.0-1")
    [nil, {}, release.merge(draft: "false"), release.merge(prerelease: nil),
     release.merge(tag_name: 123)].each do |invalid|
      assert_match(/Malformed release metadata/, check(candidate, [[invalid]]))
    end
  end
end
