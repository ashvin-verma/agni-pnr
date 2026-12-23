// Testbench of agni_shift (latency, hold) and agni_shift_bank (order, write,
// rewind) against a plain array. Run: sh run.sh
`timescale 1ns/1ns
module shift_tb;
  localparam W = 8, L = 4, K = 3, N = K * L;
  reg clk = 0;
  integer errors = 0, checks = 0;

  // ---- one loop: the latency table of agni_shift.v, L = 3
  reg a_adv = 0;
  reg [3:0] a_d = 0;
  wire [3:0] a_q;
  agni_shift #(.W(4), .L(3)) one (.clk(clk), .adv(a_adv), .d(a_d), .q(a_q));

  // ---- the bank
  reg rst = 1, adv = 0, we = 0, rewind = 0;
  reg [W-1:0] din = 0;
  wire [W-1:0] dout;
  wire busy;
  wire [$clog2(N+1)-1:0] pos;
  agni_shift_bank #(.W(W), .L(L), .K(K)) bank (
      .clk(clk), .rst(rst), .adv(adv), .we(we), .din(din), .rewind(rewind), .dout(dout), .busy(busy), .pos(pos));

  reg [W-1:0] want_m [0:N-1];   // the store as the user sees it
  integer p = 0;             // the address the user is at
  reg [31:0] r = 32'h2468_ace1;
  integer i, t, n;

  task rnd; begin r = r ^ (r << 13); r = r ^ (r >> 17); r = r ^ (r << 5); end endtask
  task edge_; begin #5 clk = 1; #5 clk = 0; end endtask
  task expect_q(input [3:0] want);
    begin
      checks = checks + 1;
      if (a_q !== want) begin errors = errors + 1; $display("one loop: q = %h, expected %h", a_q, want); end
    end
  endtask
  // look at the head, then move on (optionally replacing the word)
  task next(input integer write, input [W-1:0] val);
    begin
      checks = checks + 1;
      if (busy !== 1'b0 || pos !== p || dout !== want_m[p]) begin
        errors = errors + 1;
        $display("bank: at %0d busy %b pos %0d dout %h, expected %h", p, busy, pos, dout, want_m[p]);
      end
      adv = 1; we = write; din = val;
      edge_;
      adv = 0; we = 0;
      if (write) want_m[p] = val;
      p = (p + 1) % N;
    end
  endtask
  task hold(input integer clocks);
    begin
      adv = 0;
      for (i = 0; i < clocks; i = i + 1) begin
        rnd; din = r[W-1:0]; we = r[8];   // we and din without adv must not matter
        edge_;
      end
      we = 0;
      checks = checks + 1;
      if (pos !== p || dout !== want_m[p]) begin errors = errors + 1; $display("bank: moved during a hold at %0d", p); end
    end
  endtask
  task back;   // rewind: busy for L - idx clocks, then word 0
    begin
      n = (p % L == 0) ? 0 : L - p % L;
      rewind = 1; adv = 1;   // rewind wins over adv
      edge_;
      rewind = 0; adv = 0;
      for (i = 0; i < n; i = i + 1) begin
        checks = checks + 1;
        if (busy !== 1'b1) begin errors = errors + 1; $display("bank: not busy while finishing a turn"); end
        adv = i[0]; we = 1; rnd; din = r[W-1:0];   // adv and we while busy are ignored
        edge_;
      end
      adv = 0; we = 0;
      p = 0;
      checks = checks + 1;
      if (busy !== 1'b0 || pos !== 0 || dout !== want_m[0]) begin
        errors = errors + 1;
        $display("bank: after rewind busy %b pos %0d dout %h, expected %h", busy, pos, dout, want_m[0]);
      end
    end
  endtask

  initial begin
    // one loop, L = 3: adv 1 1 0 1 1 1, d a b - c e f -> q 0 0 0 a b c
    expect_q(4'h0);
    a_adv = 1; a_d = 4'ha; edge_; expect_q(4'h0);
    a_d = 4'hb; edge_; expect_q(4'h0);
    a_adv = 0; a_d = 4'h7; edge_; expect_q(4'h0);
    a_adv = 1; a_d = 4'hc; edge_; expect_q(4'ha);
    a_d = 4'he; edge_; expect_q(4'hb);
    a_d = 4'hf; edge_; expect_q(4'hc);
    a_adv = 0; repeat (5) edge_; expect_q(4'hc);   // hold
    a_adv = 1; a_d = 4'h1; edge_; expect_q(4'he);

    // the bank: every word is 0 at time zero
    for (i = 0; i < N; i = i + 1) want_m[i] = 0;
    edge_; rst = 0;
    for (t = 0; t < N; t = t + 1) next(0, 0);          // read the zeros, one full pass
    for (t = 0; t < N; t = t + 1) begin rnd; next(1, r[W-1:0]); end   // fill
    for (t = 0; t < N; t = t + 1) begin next(0, 0); if (t == 5) hold(3); end   // read back, a hold inside
    // a cache: step t scans words 0 .. t-1, writes word t, goes back to the start
    for (t = 0; t < N; t = t + 1) begin
      for (n = 0; n < t; n = n + 1) next(0, 0);
      rnd; next(1, r[W-1:0]);
      if (t == 6) hold(2);
      back;
    end
    for (t = 0; t < N; t = t + 1) next(0, 0);
    // random: reads, writes, holds, rewinds
    for (t = 0; t < 400; t = t + 1) begin
      rnd;
      case (r[11:9])
        3'd0: hold(1 + r[1:0]);
        3'd1: back;
        3'd2, 3'd3: next(1, r[W-1:0]);
        default: next(0, 0);
      endcase
    end
    back;
    for (t = 0; t < N; t = t + 1) next(0, 0);
    $display("%0d checks, %0d errors", checks, errors);
    if (errors == 0) $display("TB PASS"); else $display("TB FAIL");
    $finish;
  end
endmodule
