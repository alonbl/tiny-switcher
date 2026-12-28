require "minitest/autorun"
require "open3"
require "tmpdir"

class PrepareCaskTest < Minitest::Test
  ARCHIVE = "tiny-switcher-1.2.3-004-arm64.zip"

  def prepare(files, tag = "v1.2.3-004")
    Dir.mkdir("build") unless Dir.exist?("build")
    Dir.mktmpdir("cask-", "build") do |dir|
      files.each { |name, contents| File.binwrite(File.join(dir, name), contents) }
      output, status = Open3.capture2e(
        RbConfig.ruby, File.join(__dir__, "prepare-cask.rb"), tag, dir
      )
      yield output, status, File.join(dir, "tiny-switcher.rb")
    end
  end

  def test_archive_output_and_cask
    prepare({ ARCHIVE => "abc" }) do |output, status, path|
      assert status.success?, output
      assert_equal "archive=#{ARCHIVE}\n", output
      cask = File.read(path)
      assert_includes cask, 'version "1.2.3,004"'
      assert_includes cask, 'sha256 "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"'
      assert system(RbConfig.ruby, "-c", path)
    end
  end

  def test_invalid_archives_produce_no_cask
    [{}, { ARCHIVE => "" }, { "wrong.zip" => "abc" },
     { ARCHIVE => "abc", ".extra.zip" => "def" }].each do |files|
      prepare(files) do |output, status, path|
        refute status.success?
        assert_match(/exactly one nonempty/, output)
        refute File.exist?(path)
      end
    end
  end

  def test_invalid_tag
    prepare({}, "v01.2.3-4") do |output, status, path|
      refute status.success?
      assert_match(/vVERSION-BUILD/, output)
      refute File.exist?(path)
    end
  end
end
