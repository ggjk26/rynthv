#include "timeline.h"
#include <array>
#include <vector>
#include <stdexcept>
#include <iostream>
using namespace rynthv::daw;
void check(bool condition,const char* message){if(!condition)throw std::runtime_error(message);}
int main(){
    const float pcm[]={1,2,3,4,5,6,7,8};
    const Region r{2,1,0.5,1};
    std::array<float,8> result{};float* out[]={result.data()};
    check(mixRegion(r,pcm,8,4,4,6,8,out,1),"region not rendered");
    check(result==std::array<float,8>{0,0,3,4,5,6,0,0},"incorrect crop or source offset");
    std::array<float,8> split{};
    float* first[]={split.data()},*second[]={split.data()+3};
    mixRegion(r,pcm,8,4,4,6,3,first,1);
    mixRegion(r,pcm,8,4,4,9,5,second,1);
    check(split==result,"split playback differs");
    std::array<float,8> loop{};float* again[]={loop.data()};
    mixRegion(r,pcm,8,4,4,6,8,again,1);
    check(loop==result,"loop / seek retained stale cursor");
    std::array<float,4> resampled{};float* converted[]={resampled.data()};
    mixRegion(r,pcm,8,4,8,16,4,converted,1);
    check(resampled==std::array<float,4>{3,3.5f,4,4.5f},"rate conversion");
    std::array<float,4> silence{};float* invalid[]={silence.data()};
    check(!mixRegion({2,2,0.5,1},pcm,8,4,4,8,4,invalid,1),"unadvertised time stretch");
    check(!mixRegion({2,1,0.5,1},pcm,8,4,4,0,4,invalid,1),"outside region rendered");
    check(!mixRegion({2,1,0.5,1},pcm,8,4,0,8,4,invalid,1),"invalid rate");
    check(silence==std::array<float,4>{},"silence altered");
    const float stereo[]={1,-1,2,-2,3,-3,4,-4};
    std::array<float,4> left{},right{};
    float* outputs[]={left.data(),right.data()};
    check(mixRegion({0,1,0,1},stereo,8,4,4,0,4,outputs,2,2),"stereo render failed");
    check(left==std::array<float,4>{1,2,3,4},"left channel mapping");
    check(right==std::array<float,4>{-1,-2,-3,-4},"right channel mapping");
    std::cout<<"Region timeline tests passed\n";
}
