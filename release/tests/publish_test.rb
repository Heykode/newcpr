require "minitest/autorun"
require "tmpdir"
require "fileutils"
require "open3"
require_relative "../release-metadata"

class PublishTest < Minitest::Test
  SCRIPT = File.expand_path("../publish", __dir__)

  def setup
    @tmp = Dir.mktmpdir("cpr-publish-test")
    @repo = File.join(@tmp, "repo")
    @remote = File.join(@tmp, "remote.git")
    @bin = File.join(@tmp, "bin")
    FileUtils.mkdir_p([@repo, @bin, File.join(@repo, "release")])
    @env = {
      "GIT_CONFIG_GLOBAL" => File::NULL, "GIT_CONFIG_NOSYSTEM" => "1",
      "GIT_AUTHOR_NAME" => "Synthetic Test", "GIT_COMMITTER_NAME" => "Synthetic Test",
      "GIT_AUTHOR_EMAIL" => "test@users.noreply.github.com",
      "GIT_COMMITTER_EMAIL" => "test@users.noreply.github.com",
      "PATH" => "#{@bin}:#{ENV.fetch("PATH")}"
    }
    # Only gh is mocked. Git fetch/tag/push run against a disposable local bare repo.
    File.write(File.join(@bin, "gh"), <<~SH)
      #!/bin/sh
      case "$1" in
        auth) exit 0 ;;
        repo) echo example/test ;;
        workflow) exit 0 ;;
        api) exit 0 ;;
        *) exit 1 ;;
      esac
    SH
    FileUtils.chmod(0755, File.join(@bin, "gh"))
    command("git", "init", "--bare", "--quiet", @remote)
    git("init", "--quiet", "-b", "main")
    git("config", "user.name", "Synthetic Test")
    git("config", "user.email", "test@users.noreply.github.com")
    File.write(File.join(@repo, "release/version.yaml"), "version: \"0.1.0\"\n")
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.0\n\nInitial\n")
    File.write(File.join(@repo, "source.txt"), "unchanged\n")
    %w[release/toolchains.rb release/release-metadata.rb release/platforms.yaml backend/rust-toolchain.toml deploy/Dockerfile].each do |path|
      FileUtils.mkdir_p(File.dirname(File.join(@repo, path)))
      FileUtils.cp(File.join(File.expand_path("../..", __dir__), path), File.join(@repo, path))
    end
    git("add", ".")
    git("commit", "--quiet", "-m", "initial")
    git("remote", "add", "origin", @remote)
    git("push", "--quiet", "-u", "origin", "main")
  end

  def teardown
    FileUtils.remove_entry(@tmp)
  end

  def test_unstaged_and_staged_notes_are_published_with_version
    [false, true].each do |staged|
      version = staged ? "0.1.2" : "0.1.1"
      notes = "# v#{version}\n\nSynthetic update\n"
      File.write(File.join(@repo, "release/notes.md"), notes)
      git("add", "release/notes.md") if staged
      output, status = publish(version)
      assert status.success?, output
      frozen = git("show", "v#{version}:release/notes.md")
      assert_equal notes, frozen
      assert_equal "version: \"#{version}\"\n", git("show", "v#{version}:release/version.yaml")
      assert_equal "", git("status", "--porcelain")
      assert_equal git("rev-parse", "HEAD"), git("rev-parse", "origin/main")
      refute_includes git("log", "-1", "--format=%B"), "Co-authored-by:"
    end
  end

  def test_only_explicit_co_authors_are_added_and_check_remains_read_only
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    before = [git("rev-parse", "HEAD"), git("status", "--porcelain")]
    authors = ["First Author <first@users.noreply.github.com>", "Second <second@users.noreply.github.com>"]
    args = authors.flat_map { |author| ["--co-author", author] } + ["0.1.1"]
    ["bad", "Bad <bad>", "#{authors.first}\nOther: injected", nil].each do |invalid|
      output, status = publish("--co-author", *[invalid].compact, "0.1.1")
      refute status.success?, output
      assert_includes output, "--co-author requires"
    end
    output, status = publish("--check", *args)
    assert status.success?, output
    assert_equal before, [git("rev-parse", "HEAD"), git("status", "--porcelain")]
    assert_equal "", git("tag", "--list")
    output, status = publish(*args)
    assert status.success?, output
    assert_equal authors, git("log", "-1", "--format=%(trailers:key=Co-authored-by,valueonly)").lines.map(&:strip).reject(&:empty?)
  end

  def test_preparing_a_version_preserves_the_published_channel_table
    published = "published:\n  '0':\n    stable: 0.1.0\n"
    File.write(File.join(@repo, "release/version.yaml"), "version: \"0.1.0\"\n" + published)
    git("add", "release/version.yaml")
    git("commit", "--quiet", "-m", "seed published channel")
    git("push", "--quiet")
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    output, status = publish("0.1.1")
    assert status.success?, output
    assert_equal "version: \"0.1.1\"\n" + published, git("show", "v0.1.1:release/version.yaml")
  end

  def test_rejects_clean_wrong_or_empty_notes_without_mutating_history
    initial = git("rev-parse", "HEAD")
    [nil, "# v9.9.9\n\nWrong\n", "# v0.1.1\n\n",
     "# v0.1.1\n\n# v0.1.0\n\nHistorical notes\n"].each do |notes|
      File.write(File.join(@repo, "release/notes.md"), notes) if notes
      output, status = publish("0.1.1")
      refute status.success?, output
      assert_equal initial, git("rev-parse", "HEAD")
      assert_equal "", git("tag", "--list")
      assert_equal "version: \"0.1.0\"\n", File.read(File.join(@repo, "release/version.yaml"))
    end
  end

  def test_rejects_unrelated_staged_and_unstaged_changes
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    File.write(File.join(@repo, "source.txt"), "pending implementation\n")
    [false, true].each do |staged|
      git("add", "source.txt") if staged
      output, status = publish("0.1.1")
      refute status.success?, output
      assert_equal "", git("tag", "--list")
      assert_equal "version: \"0.1.0\"\n", File.read(File.join(@repo, "release/version.yaml"))
    end
  end

  def test_normalizes_one_tag_prefix_before_creating_metadata_and_refs
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    output, status = publish("vv0.1.1")
    refute status.success?, output
    assert_equal "", git("tag", "--list")
    output, status = publish("v0.1.1")
    assert status.success?, output
    assert_equal "v0.1.1\n", git("tag", "--list")
    assert_equal "version: \"0.1.1\"\n", git("show", "v0.1.1:release/version.yaml")
  end

  def test_check_preserves_files_refs_index_and_remote
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    before = [git("show-ref"), git("ls-remote", "origin"), File.binread(File.join(@repo, ".git/index"))]
    output, status = publish("--check", "0.1.1")
    assert status.success?, output
    assert_includes output, "Preflight passed"
    assert_equal before, [git("show-ref"), git("ls-remote", "origin"), File.binread(File.join(@repo, ".git/index"))]
    assert_equal "version: \"0.1.0\"\n", File.read(File.join(@repo, "release/version.yaml"))
  end

  def test_release_baselines_follow_public_reachable_channels
    tags = %w[v1.0.0 v1.1.0-rc.1 v1.1.0-rc.2 v1.1.0 v1.2.0-beta.1]
    tags.each { |tag| git("tag", tag) }
    # Reachable tags without Releases and inconsistent prerelease metadata are excluded.
    git("tag", "v1.1.1")
    git("tag", "v1.1.9") # No published Release.
    unrelated = git("commit-tree", "HEAD^{tree}", "-m", "unreachable release").strip
    git("tag", "v1.1.8", unrelated)
    releases = tags.map { |tag| "#{tag}\t#{ReleaseMetadata.prerelease?(tag)}" }
    releases << "v1.1.1\ttrue"
    releases << "v1.1.8\tfalse" # Published, but not reachable from HEAD.
    File.write(File.join(@bin, "gh"), <<~RUBY)
      #!/usr/bin/env ruby
      expected = ['api', '--paginate', 'repos/example/test/releases?per_page=100', '--jq',
        '.[] | select(.draft == false) | [.tag_name, .prerelease] | @tsv']
      abort 'wrong release query or missing draft filter' unless ARGV == expected
      puts #{releases.inspect}
    RUBY
    cases = { "1.1.0" => "v1.0.0", "1.1.0-rc.3" => "v1.1.0-rc.2",
              "1.2.0-rc.1" => "v1.2.0-beta.1", "1.2.0" => "v1.1.0",
              "1.0.0" => nil, "1.1.0-exp.2" => nil }
    cases.each do |version, expected|
      output, status = Open3.capture2e(@env.merge("GITHUB_REPOSITORY" => "example/test"),
        "ruby", "-r", "./release/release-metadata", "-e",
        "puts ReleaseMetadata.previous_tag(ARGV.fetch(0)).to_s", version, chdir: @repo)
      assert status.success?, output
      assert_equal expected.to_s, output.strip
    end
  end

  def test_workflow_assembles_handwritten_notes_and_installation_at_publication
    workflow = YAML.load_file(File.expand_path("../../.github/workflows/release.yml", __dir__))
    steps = workflow.fetch("jobs").values.flat_map { |job| job.fetch("steps", []) }
    step = steps.find { |entry| entry["name"] == "Prepare release description" }
    File.write(File.join(@repo, "release/notes.md"), "# v1.1.0\n\n手写说明\n\n# v1.0.0\n\n旧版说明\n")
    ["release", "experimental"].each do |build|
      ["", "v1.0.0"].each do |previous|
        env = @env.merge("BUILD_TYPE" => build, "PREVIOUS_TAG" => previous,
          "RELEASE_TAG" => "v1.1.0", "GITHUB_REPOSITORY" => "example/test", "INSTALLATION_NOTES" => "安装说明")
        output, status = Open3.capture2e(env, "bash", "-e", "-c", step.fetch("run"), chdir: @repo)
        assert status.success?, output
        body = File.read(File.join(@repo, "release-body.md"))
        assert_includes body, "手写说明"
        refute_includes body, "旧版说明"
        refute_includes body, "# v1.0.0"
        assert_equal build == "release", body.include?("安装说明")
        assert_equal build == "release" && previous.empty?, body.include?("Full Changelog")
      end
    end
    upload = steps.find { |entry| entry["name"] == "Upload GitHub Release assets" }.fetch("with")
    assert_includes upload.fetch("generate_release_notes"), "previous_tag != ''"
    assert_includes upload.fetch("previous_tag"), "release-info.outputs.previous_tag"
  end

  def test_backend_validation_summary_enforces_quality_and_reuse_evidence
    workflow = YAML.load_file(File.expand_path("../../.github/workflows/release.yml", __dir__))
    job = workflow.fetch("jobs").fetch("backend-validation")
    script = job.fetch("steps").first.fetch("run")
    summary = File.join(@tmp, "summary.md")
    %w[success failure cancelled skipped].each do |quality|
      [true, false].each do |run_backend|
        ["", "https://example.invalid/jobs/1"].each do |url|
          environment = { "QUALITY_RESULT" => quality, "RUN_BACKEND" => run_backend.to_s,
                          "SOURCE_SHA" => "a" * 40, "EVIDENCE_URL" => url, "GITHUB_STEP_SUMMARY" => summary }
          _, status = Open3.capture2e(environment, "bash", "-e", "-c", script)
          assert_equal quality == "success" && (run_backend || !url.empty?), status.success?
        end
      end
    end
  end

  def publish(*arguments)
    Open3.capture2e(@env, "bash", SCRIPT, *arguments, chdir: @repo)
  end

  def git(*args)
    command("git", *args)
  end

  def command(*args)
    output, status = Open3.capture2e(@env, *args, chdir: @repo)
    assert status.success?, output
    output
  end
end
