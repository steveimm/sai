## Background
There are already plenty of harnesses out there and good ones too. The biggest issue that I have from using them is that they ship with plethora of features which I don't really care or need. Additionally, some insane and bloated system prompt which doesn't really align with my use cases also seem like a waste to me. I added my own personal skill, but this can be somewhat contradicts with some rules with the one mentioned in the system prompt.

From reading forums, earlier I found out about `pi` and its simplicity in terms of how it was setup. A very short and basic system prompt, limited built-in tools, and even no MCP support (before version 1.0.0). It was also very extensible.

That was great, but some features I do generally find useful, like subagent, MCP. They can technically be installed using extension from some random developer, but I just can't force myself to use it as is. The fact that they are developed independently by many other people means that they may contradict each other for extensions which may not even have anything to do with one another. The way it's represented, the styling, they all seem like just patching holes, making the overall experience not very pleasant.

My initial solution was to built my own set of extensions which I do use. Therefore, they can all have consistent interactions, clear mechanisms which I control. So all extensions behave like a first class support.

I do like this, but I have several issues with Pi:
1. The main backend still ships with features I don't care about, for example `codemode`. Technically, I can just not use it, but this feels like a bloat to me.
2. The startup process is somewhat slow. The UI rendering is a bit finicky.
3. It is now owned by a company, so they have incentive to make money to maintain this harness. This is not a bad thing, I understand that. It's just that there were an [initial bad sign of forced advertisement](https://www.reddit.com/r/PiCodingAgent/comments/1yhvuzr/pi_191_what_did_i_just_see_pi_displaying_a_full/), which I don't want to deal with.

## Solution

Now (end of 2026 at the time of writing) with the LLM getting way better, even compared to just 1 year before, I feel like it's way easier to build and maintain solo project. This way I have full control on how it works and behaves. Other people are welcome to use it, if they want. 

So my solution is just to build personal harness which ships with all the features that I actually use, behaves the way I want it to be, and can be easily updated when I want to add more features in the future.

### Development

The initial version of this harness is built within 1 day, vibe-coded, I admit. I simply direct what I want and how to implement it, provide minimum supervision on how the code should be structured and look like. So it's like 70% vibe coded, 30% assisted.

I, however, did not one shot this. I did not start from scratch. Taking all the good designs from other harnesses that I wanted, I did research and adopt from: Pi, codex, claude code, qwen code, and deepseek harness.

They all provide a good initial skeleton, bare minimum features so that the AI agent does not wander around producing nonsense. During the work, I guided and tested how it should look, some hard and soft constraints, and checked periodically. I deployed local LLM so it can autonomously test and iterate.

Initial release up until version 1.3.0 is done using claude code. By 1.3.0, I added provider support in this harness to use claude code model as the backend, so I can use that to improve itself. Basically, from that point on, it's self-improvement.

### Stack

At the time of writing, I am not fluent in Rust, but I keep hearing about it's fast. Basically like C, but the syntax is more user-friendly. I know Rust, but never use it for big project development as I'm not fluent enough.

The reason I use Rust is because, I want a very small binary, and it has to launch blazingly fast. This is one of my biggest gripe with claude code, codex, and other harnesses I have used so far. When launching the harness, it takes so freaking long. So with this custom harness, that is basically my main requirement.

Claude code, qwen code, deepseek harness use Typescript, but I don't want to bring the runtime dependencies in order to run the harness because this bloats the binary. Codex uses Rust but the binary is like ~500MB because it contains so many features which I don't care about. 