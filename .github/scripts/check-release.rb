require "json"

def version_key(tag)
  match = tag.is_a?(String) && /\Av(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-(\d+)\z/.match(tag)
  abort "::error::Cannot compare release tag #{tag.inspect}" unless match

  match.captures.map { |part| Integer(part, 10) }
end

candidate = ENV.fetch("RELEASE_TAG")
key = version_key(candidate)
begin
  pages = JSON.parse(File.read(ARGV.fetch(0)))
rescue JSON::ParserError
  abort "::error::Malformed release JSON"
end
unless pages.is_a?(Array) && pages.all?(Array)
  abort "::error::Expected paginated release data"
end
published = pages.flatten(1)
published.each do |release|
  unless release.is_a?(Hash) && [true, false].include?(release["draft"]) &&
         [true, false].include?(release["prerelease"]) && release["tag_name"].is_a?(String)
    abort "::error::Malformed release metadata"
  end
end
previous = published.reject { |release| release.fetch("draft") || release.fetch("prerelease") }
                    .map { |release| release.fetch("tag_name") }

if ARGV[1]
  versions = File.readlines(ARGV[1]).grep(/^\s*version\b/)
  match = versions.size == 1 && /^\s*version\s+"(\d+\.\d+\.\d+),(\d+)"\s*$/.match(versions.first)
  abort "::error::Cannot determine the current Homebrew cask version" unless match

  previous << "v#{match.captures.join("-")}"
end

previous.each do |tag|
  abort "::error::#{candidate} must be newer than published version #{tag}" unless (key <=> version_key(tag)).positive?
end
