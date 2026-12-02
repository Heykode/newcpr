require 'minitest/autorun'
require 'minitest/mock'
require 'tmpdir'
require_relative '../publish-release'

class LatestRecoveryTest < Minitest::Test
  DIGEST = "sha256:#{'a' * 64}"

  def test_release_branch_contract_rejects_wrong_branch_and_build_metadata
    %w[3.61.0 3.61.0-rc.1 3.61.0-beta.1 3.61.0-alpha.1].each do |version|
      assert_equal version, ReleaseMetadata.validate_branch(version, 'refs/heads/main')
      assert_raises(RuntimeError) { ReleaseMetadata.validate_branch(version, 'refs/heads/feature/test') }
    end
    assert_equal '3.61.0-exp.1', ReleaseMetadata.validate_branch('v3.61.0-exp.1', 'refs/heads/experimental/test')
    %w[refs/heads/main refs/heads/experimental/ refs/tags/v3.61.0-exp.1].each do |ref|
      assert_raises(RuntimeError) { ReleaseMetadata.validate_branch('3.61.0-exp.1', ref) }
    end
    assert_raises(RuntimeError) { ReleaseMetadata.validate_branch('3.61.0+build', 'refs/heads/main') }
  end

  def test_tag_must_be_ancestor_of_triggering_branch_but_need_not_equal_head
    Dir.mktmpdir('release-ancestry-') do |dir|
      Dir.chdir(dir) do
        system('git', 'init', '-q', '-b', 'main', exception: true)
        system('git', 'config', 'user.name', 'Synthetic Test', exception: true)
        system('git', 'config', 'user.email', 'test@users.noreply.github.com', exception: true)
        system('git', 'commit', '--allow-empty', '-qm', 'initial', exception: true)
        first = ReleaseMetadata.git('rev-parse', 'HEAD')
        system('git', 'tag', 'v3.61.0', exception: true)
        system('git', 'commit', '--allow-empty', '-qm', 'later', exception: true)
        assert_equal first, ReleaseMetadata.tag_commit('v3.61.0', 'refs/heads/main')
        system('git', 'switch', '-q', '--orphan', 'unrelated', exception: true)
        system('git', 'commit', '--allow-empty', '-qm', 'unrelated', exception: true)
        assert_raises(RuntimeError) { ReleaseMetadata.tag_commit('v3.61.0', 'refs/heads/main') }
        assert_raises(RuntimeError) { ReleaseMetadata.tag_commit('3.61.0', 'refs/heads/main') }
      end
    end
  end

  def recover(asset_failure: false, mismatched_image: false, current: '3.60.0')
    events = []
    publisher = Object.new
    publisher.define_singleton_method(:verify_assets) do |version|
      events << [:assets, version]
      raise 'incomplete public assets' if asset_failure
      { 'id' => 123 }
    end
    digest = lambda do |ref|
      events << [:digest, ref]
      mismatched_image && ref.include?(':sha-') ? "sha256:#{'b' * 64}" : DIGEST
    end
    ReleaseMetadata.stub(:tag_commit, 'synthetic-commit') do
      PublishedChannels::Publisher.stub(:new, publisher) do
        ReleasePublication.stub(:image_digest, digest) do
          ReleasePublication.stub(:latest_release, "v#{current}") do
            ReleasePublication.stub(:latest_image, current) do
              ReleasePublication.stub(:tag, ->(*args) { events << [:tag, *args] }) do
                ReleasePublication.stub(:run, ->(*args) { events << [:api, *args]; '' }) do
                  action = -> { ReleasePublication.recover_latest(tag: 'v3.61.0', image: 'registry.example/repo', repository: 'example/repo', ref: 'refs/heads/main') }
                  if asset_failure || mismatched_image
                    assert_raises(RuntimeError, &action)
                  else
                    action.call
                  end
                end
              end
            end
          end
        end
      end
    end
    events
  end

  def test_latest_recovery_validates_assets_and_both_source_images_before_mutation
    events = recover
    assert_equal [:assets, '3.61.0'], events.first
    assert_equal [:digest, 'registry.example/repo:3.61.0'], events[1]
    assert_equal [:digest, 'registry.example/repo:sha-synthetic-commit'], events[2]
    assert_equal [:tag, 'registry.example/repo', DIGEST, 'latest'], events[3]
    assert_includes events[4], 'make_latest=true'
    [recover(asset_failure: true), recover(mismatched_image: true), recover(current: '3.62.0'), recover(current: '3.61.0')].each do |result|
      refute result.any? { |event| %i[tag api].include?(event.first) }
    end
  end
end
