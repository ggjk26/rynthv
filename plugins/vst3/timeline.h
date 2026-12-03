#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstddef>
#include <limits>

namespace rynthv::daw {
// A region identifies half-open ranges on both the host playback clock and
// the source/modification clock. The clocks are seconds, not beats or frames.
struct Region {
    double playbackStart, playbackDuration, sourceStart, sourceDuration;
    bool valid() const noexcept {
        return std::isfinite(playbackStart) && std::isfinite(playbackDuration)
            && std::isfinite(sourceStart) && std::isfinite(sourceDuration)
            && playbackDuration > 0.0 && sourceDuration > 0.0
            && std::isfinite(playbackStart + playbackDuration)
            && std::isfinite(sourceStart + sourceDuration);
    }
    // Initial ARA integration advertises no time-stretch transformations.
    bool unstretched() const noexcept {
        return valid() && std::abs(playbackDuration-sourceDuration) <= 1e-8 * std::max(1.0, sourceDuration);
    }
};

inline float sampleAt(const float* pcm, std::size_t count, double sourceSample) noexcept {
    if (!pcm || !std::isfinite(sourceSample) || sourceSample < 0.0 || sourceSample >= static_cast<double>(count))
        return 0.0f;
    const auto index=static_cast<std::size_t>(sourceSample);
    const float a=pcm[index], b=index+1<count?pcm[index+1]:0.0f;
    return a+(b-a)*static_cast<float>(sourceSample-static_cast<double>(index));
}

// Output is already cleared or contains other region contributions.
// No allocation, model access, I/O, locks, or state carried between calls.
// Absolute host positions make seeks, loops, and split block delivery identical.
inline bool mixRegion(const Region& r, const float* pcm, std::size_t count, double sourceRate,
                      double hostRate, std::int64_t hostStart, int frames,
                      float* const* channels, int channelCount) noexcept {
    if (!r.unstretched() || !std::isfinite(sourceRate) || sourceRate<=0.0
        || !std::isfinite(hostRate) || hostRate<=0.0 || frames<=0 || channelCount<=0 || !channels)
        return false;
    bool audible=false;
    for (int i=0; i<frames; ++i) {
        const double t=(static_cast<double>(hostStart)+static_cast<double>(i))/hostRate;
        const double relative=t-r.playbackStart;
        if (relative<0.0 || relative>=r.playbackDuration) continue;
        const double sourceTime=r.sourceStart+relative;
        if (sourceTime>=r.sourceStart+r.sourceDuration) continue;
        const float value=sampleAt(pcm,count,sourceTime*sourceRate);
        audible|=value!=0.0f;
        for(int c=0;c<channelCount;++c) if(channels[c]) channels[c][i]+=value;
    }
    return audible;
}
}
